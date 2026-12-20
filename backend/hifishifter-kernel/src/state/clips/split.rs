//! Clip splitting, including split transitions.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::state::model::*;
use std::collections::{HashMap, HashSet};

impl TimelineState {
    /// Assigns the SnapOffset to one of the two split parts by the marker's **absolute
    /// timeline position**: the part containing the marker inherits "marker - part start",
    /// the other gets 0; the right part wins (extend-overlap can move its start past the
    /// marker). Call only after both parts' **final geometry** is known: for plain
    /// `split_clip` the cut is final; for `split_clip_with_transition` call it after the
    /// transition has shifted the right start / extended the left end.
    fn assign_snap_offset_to_split(&mut self, left_id: &str, right_id: &str, marker_pos_sec: f64) {
        let Some(l_idx) = self.clips.iter().position(|c| c.id == left_id) else {
            return;
        };
        let Some(r_idx) = self.clips.iter().position(|c| c.id == right_id) else {
            return;
        };
        let m = marker_pos_sec.max(0.0);
        let (r_start, r_len) = {
            let r = &self.clips[r_idx];
            (r.start_sec, r.length_sec)
        };
        let (l_start, l_len) = {
            let l = &self.clips[l_idx];
            (l.start_sec, l.length_sec)
        };
        if m >= r_start - 1e-9 {
            self.clips[r_idx].snap_offset_sec = (m - r_start).min(r_len.max(0.0));
            self.clips[l_idx].snap_offset_sec = 0.0;
        } else {
            self.clips[l_idx].snap_offset_sec = (m - l_start).clamp(0.0, l_len.max(0.0));
            self.clips[r_idx].snap_offset_sec = 0.0;
        }
    }

    /// Whether the clip can be split at `split_sec` (changes no state). The command layer
    /// asks before `checkpoint_timeline` so a split on a clip edge leaves no empty undo step.
    /// The edge tolerance (`1e-6` s) must equal the one in `split_clip` and the frontend
    /// `SPLIT_EDGE_EPSILON_SEC`; this is the only backend implementation (see docs).
    pub fn can_split_at(&self, clip_id: &str, split_sec: f64) -> bool {
        let Some(clip) = self.clips.iter().find(|c| c.id == clip_id) else {
            return false;
        };
        if !split_sec.is_finite() {
            return false;
        }
        let start = clip.start_sec;
        let end = start + clip.length_sec;
        let split = split_sec.clamp(start, end);
        split > start + 1e-6 && split < end - 1e-6
    }

    pub fn split_clip(&mut self, clip_id: &str, split_sec: f64) -> Option<String> {
        let idx = self.clips.iter().position(|c| c.id == clip_id)?;

        // Splitting is container-level: regardless of "sync edit all takes", every take's
        // source window / MIDI content is cut to its side.
        let mut left = self.clips[idx].clone();
        // Write the latest active-projection edits back to their take first (keeps other
        // takes and the legacy direct-edit behavior).
        left.sync_take_from_flat();
        let start = left.start_sec;
        let end = start + left.length_sec;
        // NaN must be stopped here: `f64::clamp` returns NaN and both comparisons below are
        // false, so NaN would pass the edge test and create a NaN-length clip. This entry is
        // shared by the command layer and undo/redo, so the guard sits innermost.
        if !split_sec.is_finite() {
            return None;
        }
        let split = split_sec.clamp(start, end);
        if split <= start + 1e-6 || split >= end - 1e-6 {
            return None;
        }

        self.ensure_project_end_sec(end);

        let left_len = split - start;
        let right_len = end - split;
        let clip_rate = if left.clip_playback_rate.is_finite() && left.clip_playback_rate > 1e-6 {
            left.clip_playback_rate as f64
        } else {
            1.0
        };

        // The right side must derive from the same pre-split take snapshot, never from the
        // already rewritten left take.
        let source_clip = left.clone();

        left.length_sec = left_len;
        for take in &mut left.takes {
            split_clip_take_window(take, clip_rate, left_len, right_len, false);
        }

        // Fade semantics on split:
        // - fade-in is anchored to the original start, so only the left clip should keep it.
        // - fade-out is anchored to the original end, so only the right clip should keep it.
        // - New cut edges (left clip's right, right clip's left) inherit **no fades**, neither
        //   auto crossfade nor manual.
        left.fade_in_sec = left.fade_in_sec.min(left_len.max(0.0));
        left.fade_out_sec = 0.0;
        left.auto_fade_out_sec = 0.0;
        left.auto_fade_in_sec = left.auto_fade_in_sec.min(left_len.max(0.0));

        // SnapOffset ownership is resolved once both parts' final geometry is known.
        let marker_pos_sec = start + left.snap_offset_sec;

        let mut right = source_clip.clone();
        right.id = new_id("clip");
        right.remap_take_ids();
        right.start_sec = split;
        right.length_sec = right_len;
        right.fade_in_sec = 0.0;
        right.fade_out_sec = right.fade_out_sec.min(right_len.max(0.0));
        right.auto_fade_in_sec = 0.0;
        right.auto_fade_out_sec = right.auto_fade_out_sec.min(right_len.max(0.0));
        for take in &mut right.takes {
            split_clip_take_window(take, clip_rate, left_len, right_len, true);
        }

        // Propagate group_id to the split-off right clip
        right.group_id = left.group_id.clone();

        // Materialize the active take into the projection for existing render/edit consumers.
        left.normalize_takes();
        right.normalize_takes();
        self.clips[idx] = left;

        let right_id = right.id.clone();
        self.clips.push(right);
        self.assign_snap_offset_to_split(clip_id, &right_id, marker_pos_sec);
        Some(right_id)
    }

    /// Splits a clip, then applies fades or extend-overlap per the global "split transition".
    pub fn split_clip_with_transition(
        &mut self,
        clip_id: &str,
        split_sec: f64,
        opts: &SplitTransitionOptions,
    ) -> Option<String> {
        // Snapshot pre-split geometry and SnapOffset: extend-overlap moves the right start and
        // extends the left end, so SnapOffset ownership is recomputed from the **final
        // geometry** (overriding split_clip's cut-boundary pre-assignment).
        let (orig_start_sec, orig_snap_offset_sec) = {
            let c = self.clips.iter().find(|c| c.id == clip_id)?;
            (c.start_sec, c.snap_offset_sec)
        };
        let right_id = self.split_clip(clip_id, split_sec)?;
        let effective_duration_sec = match opts.duration_unit {
            SplitTransitionDurationUnit::Seconds => opts.duration_sec,
            SplitTransitionDurationUnit::Percent => {
                let left_len = self
                    .clips
                    .iter()
                    .find(|c| c.id == clip_id)
                    .map(|c| c.length_sec)
                    .unwrap_or(0.0);
                let right_len = self
                    .clips
                    .iter()
                    .find(|c| c.id == right_id)
                    .map(|c| c.length_sec)
                    .unwrap_or(0.0);
                (left_len + right_len) * opts.duration_percent / 100.0
            }
        };
        /*
         * Split transitions serve audio only. With a MIDI active take (MIDI take / legacy
         * pitch reference) fades and extend-overlap have nothing to act on and would leave
         * invisible fade/overlap geometry that makes neighbouring audio crossfade wrongly.
         * The split itself still happens; only the transition is skipped.
         */
        let midi_involved = [Some(clip_id), Some(right_id.as_str())]
            .into_iter()
            .flatten()
            .any(|id| {
                self.clips
                    .iter()
                    .find(|clip| clip.id == id)
                    .is_some_and(|clip| clip.midi_content_kind().is_some())
            });
        if opts.enabled
            && !midi_involved
            && effective_duration_sec.is_finite()
            && effective_duration_sec > 0.0
        {
            self.apply_split_transition(clip_id, &right_id, opts, effective_duration_sec);
        }

        // SnapOffset recompute: extend-overlap already moved the right start / left end;
        // reassign by the same rule on the final geometry (overrides split_clip's pre-assignment).
        let marker_pos_sec = orig_start_sec + orig_snap_offset_sec;
        self.assign_snap_offset_to_split(clip_id, &right_id, marker_pos_sec);
        Some(right_id)
    }

    fn apply_split_transition(
        &mut self,
        left_id: &str,
        right_id: &str,
        opts: &SplitTransitionOptions,
        duration_sec: f64,
    ) {
        let Some(left_idx) = self.clips.iter().position(|c| c.id == left_id) else {
            return;
        };
        let Some(right_idx) = self.clips.iter().position(|c| c.id == right_id) else {
            return;
        };

        let duration = duration_sec.max(0.0);
        if duration <= 0.0 {
            return;
        }

        // Fade-only mode creates "manual fades" at the cut (not following overlap). With
        // opts.curve=None ("keep") shape/dir are left untouched; otherwise the new preset is
        // written (including per-side default curvature).
        let set_manual_fade = |left: &mut Clip, right: &mut Clip, fade_len: f64| {
            left.fade_out_sec = fade_len.min(left.length_sec);
            right.fade_in_sec = fade_len.min(right.length_sec);
            left.auto_fade_out_sec = 0.0;
            right.auto_fade_in_sec = 0.0;
            if let Some((shape, dir_in, dir_out)) =
                opts.curve.as_deref().and_then(split_transition_curve_spec)
            {
                left.fade_out_shape = shape;
                left.fade_out_dir = dir_out;
                right.fade_in_shape = shape;
                right.fade_in_dir = dir_in;
            }
        };
        // Extend-overlap mode: the overlap crossfade goes into the "auto crossfade" length
        // (follows the overlap; zero once separated, manual fade restored).
        let set_auto_fade = |left: &mut Clip, right: &mut Clip, fade_len: f64| {
            left.auto_fade_out_sec = fade_len.min(left.length_sec);
            right.auto_fade_in_sec = fade_len.min(right.length_sec);
            left.fade_out_sec = 0.0;
            right.fade_in_sec = 0.0;
            if let Some((shape, dir_in, dir_out)) =
                opts.curve.as_deref().and_then(split_transition_curve_spec)
            {
                left.fade_out_shape = shape;
                left.fade_out_dir = dir_out;
                right.fade_in_shape = shape;
                right.fade_in_dir = dir_in;
            }
        };

        match opts.mode {
            SplitTransitionMode::FadeOnly => {
                let (left, right) = self.clips.split_at_mut(right_idx);
                set_manual_fade(&mut left[left_idx], &mut right[0], duration);
            }
            SplitTransitionMode::ExtendOverlap => {
                // Both clips extend outward by X, forming a 2X-second overlap. Source media is
                // not limiting (product decision: unbounded both ways); the render pipeline
                // fills beyond-source parts with silence. Only the timeline constraint remains
                // (the later clip cannot cross time 0).
                let left_rate = {
                    let left = &self.clips[left_idx];
                    if left.playback_rate.is_finite() && left.playback_rate > 0.0 {
                        left.playback_rate as f64
                    } else {
                        1.0
                    }
                };
                let left_grow = duration.max(0.0);

                let right_rate = {
                    let right = &self.clips[right_idx];
                    if right.playback_rate.is_finite() && right.playback_rate > 0.0 {
                        right.playback_rate as f64
                    } else {
                        1.0
                    }
                };
                let right_grow = duration.min(self.clips[right_idx].start_sec).max(0.0);

                let overlap_sec = left_grow + right_grow;
                if overlap_sec <= 0.0 {
                    return;
                }

                // Extend the earlier clip's end by left_grow and widen the source range so
                // content keeps its timeline position (like dragging the clip end). Loop clips
                // fill the extension by wrapping (source window unchanged); non-loop derive the
                // forward end / reversed start from the growth, beyond-media being silence.
                //
                // Same discipline as split: apply the same transform to every take's window by
                // its own combined rate (clip multiplier x take rate), or an inactive
                // reversed/loop take would be off by grow*rate seconds.
                {
                    let left = &mut self.clips[left_idx];
                    let clip_rate =
                        if left.clip_playback_rate.is_finite() && left.clip_playback_rate > 1e-6 {
                            left.clip_playback_rate as f64
                        } else {
                            1.0
                        };
                    let combined = |take_rate: f32| -> f64 {
                        let tr = if take_rate.is_finite() && take_rate > 1e-6 {
                            take_rate as f64
                        } else {
                            1.0
                        };
                        clip_rate * tr
                    };
                    left.length_sec += left_grow;
                    if !left.loop_enabled {
                        if left.reversed {
                            for take in &mut left.takes {
                                take.source_start_sec -= left_grow * combined(take.playback_rate);
                            }
                            left.source_start_sec -= left_grow * left_rate;
                        } else {
                            for take in &mut left.takes {
                                take.source_end_sec += left_grow * combined(take.playback_rate);
                            }
                            left.source_end_sec += left_grow * left_rate;
                        }
                    }
                    // The window is written on the active projection; write it back to the
                    // take now or later clone paths (copy/paste/merge) overwrite the extension.
                    left.sync_take_from_flat();
                }

                // Extend the later clip's start by right_grow and widen the source range.
                {
                    let media_dur = self.source_file_duration_sec(&self.clips[right_idx]);
                    // Loop anchor wrap: keep as is when the media duration is unknown.
                    let wrap_anchor = |value: f64| -> f64 {
                        match media_dur.filter(|d| d.is_finite() && *d > 1e-9) {
                            Some(d) => {
                                let m = value % d;
                                if m < 0.0 {
                                    m + d
                                } else {
                                    m
                                }
                            }
                            None => value,
                        }
                    };
                    let right = &mut self.clips[right_idx];
                    let clip_rate = if right.clip_playback_rate.is_finite()
                        && right.clip_playback_rate > 1e-6
                    {
                        right.clip_playback_rate as f64
                    } else {
                        1.0
                    };
                    let combined = |take_rate: f32| -> f64 {
                        let tr = if take_rate.is_finite() && take_rate > 1e-6 {
                            take_rate as f64
                        } else {
                            1.0
                        };
                        clip_rate * tr
                    };
                    right.start_sec = (right.start_sec - right_grow).max(0.0);
                    right.length_sec += right_grow;
                    if right.loop_enabled {
                        // Loop: growing the head without moving the window would re-consume from
                        // the old phase and misalign the crossfade. Move the anchor back along
                        // the consumption direction and wrap (forward subtract / reversed add) so
                        // content keeps its absolute timeline position, like the non-loop branch.
                        if right.reversed {
                            right.source_end_sec =
                                wrap_anchor(right.source_end_sec + right_grow * right_rate);
                        } else {
                            right.source_start_sec =
                                wrap_anchor(right.source_start_sec - right_grow * right_rate);
                        }
                        // Each take wraps at its own media duration.
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            let take_media = clip_take_media_duration_sec(take)
                                .filter(|d| d.is_finite() && *d > 1e-9);
                            let take_wrap = |value: f64| -> f64 {
                                match take_media {
                                    Some(d) => {
                                        let m = value % d;
                                        if m < 0.0 {
                                            m + d
                                        } else {
                                            m
                                        }
                                    }
                                    None => value,
                                }
                            };
                            if right.reversed {
                                take.source_end_sec =
                                    take_wrap(take.source_end_sec + right_grow * r);
                            } else {
                                take.source_start_sec =
                                    take_wrap(take.source_start_sec - right_grow * r);
                            }
                        }
                    } else if right.reversed {
                        // Reversed non-loop: head extension pushes the anchor (source_end) past
                        // the media duration -> leading silence, no clamp. The window start is
                        // derived from the new anchor/length (stored fields == consumed window).
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            take.source_end_sec += right_grow * r;
                            take.source_start_sec = take.source_end_sec - right.length_sec * r;
                        }
                        right.source_end_sec += right_grow * right_rate;
                        right.source_start_sec =
                            right.source_end_sec - right.length_sec * right_rate;
                    } else {
                        // Forward non-loop: head extension pushes the start below the media start
                        // -> leading silence (derived window), no clamp to 0; the end is derived
                        // too (stored fields == consumed window).
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            take.source_start_sec -= right_grow * r;
                            take.source_end_sec = take.source_start_sec + right.length_sec * r;
                        }
                        right.source_start_sec -= right_grow * right_rate;
                        right.source_end_sec =
                            right.source_start_sec + right.length_sec * right_rate;
                    }
                    // As on the left: source-window changes must be written back to the take.
                    right.sync_take_from_flat();
                }

                if opts.overlap_fades {
                    let (left, right) = self.clips.split_at_mut(right_idx);
                    set_auto_fade(&mut left[left_idx], &mut right[0], overlap_sec);
                }
            }
        }

        if let Some(clip) = self.clips.get(left_idx) {
            self.ensure_project_end_sec(clip.start_sec + clip.length_sec);
        }
    }

    fn source_file_duration_sec(&self, clip: &Clip) -> Option<f64> {
        if let (Some(frames), Some(sample_rate)) = (clip.duration_frames, clip.source_sample_rate) {
            if sample_rate > 0 && frames > 0 {
                return Some(frames as f64 / sample_rate as f64);
            }
        }
        if let Some(duration) = clip.duration_sec {
            if duration.is_finite() && duration > 0.0 {
                return Some(duration);
            }
        }
        None
    }

    /// Split multiple clips at the same position.
    /// - Left halves keep the original group_id.
    /// - Right halves get a new group_id (per original group).
    /// - Unsplit clips in affected groups are assigned to left or right side by position.
    /// - Groups with fewer than 2 members after reassignment are dissolved.
    pub fn split_clips_at(&mut self, clip_ids: &[String], split_sec: f64) {
        self.split_clips_at_with_options(clip_ids, split_sec, None);
    }

    /// Like `split_clips_at`, applying the "split transition" setting to each split.
    pub fn split_clips_at_with_transition(
        &mut self,
        clip_ids: &[String],
        split_sec: f64,
        opts: &SplitTransitionOptions,
    ) {
        self.split_clips_at_with_options(clip_ids, split_sec, Some(opts));
    }

    fn split_clips_at_with_options(
        &mut self,
        clip_ids: &[String],
        split_sec: f64,
        opts: Option<&SplitTransitionOptions>,
    ) {
        // 1. Collect affected group IDs from input clips
        let affected_groups: HashSet<Option<String>> = clip_ids
            .iter()
            .filter_map(|cid| {
                self.clips
                    .iter()
                    .find(|c| c.id == *cid)
                    .map(|c| c.group_id.clone())
            })
            .collect();

        // 2. Record clip IDs before split
        let before_ids: HashSet<String> = self.clips.iter().map(|c| c.id.clone()).collect();

        // 3. Split each input clip
        for cid in clip_ids {
            if let Some(opts) = opts {
                let _ = self.split_clip_with_transition(cid, split_sec, opts);
            } else {
                let _ = self.split_clip(cid, split_sec);
            }
        }

        // 4. Identify newly created clip IDs (right halves)
        let new_ids: HashSet<String> = self
            .clips
            .iter()
            .map(|c| c.id.clone())
            .filter(|id| !before_ids.contains(id))
            .collect();

        if new_ids.is_empty() {
            return;
        }

        // 5. Generate the right-group UUID only for groups that **really split**. A cut point may
        //    be clamped outside its clip (None, no new clip); such groups must not migrate.
        //    Test: a clip added by this call appears in the group (the right half inherits the
        //    group id, see split_clip).
        let mut right_group_map: HashMap<String, Option<String>> = HashMap::new();
        for gid_opt in &affected_groups {
            let Some(ref gid) = gid_opt else { continue };
            let has_actual_split = self
                .clips
                .iter()
                .any(|clip| new_ids.contains(&clip.id) && clip.group_id.as_ref() == Some(gid));
            if has_actual_split {
                right_group_map.insert(gid.clone(), Some(new_id("group")));
            }
        }

        // 6. Right-side migration (split groups only): new right halves and unsplit members
        //    fully right of the cut join the new group; left members keep the old group.
        for (gid, new_gid) in &right_group_map {
            let Some(ref migrated_gid) = new_gid else {
                continue;
            };
            for clip in self.clips.iter_mut() {
                if clip.group_id.as_ref() != Some(gid) {
                    continue;
                }
                // New right halves and unsplit members fully right of the cut join the new group.
                if new_ids.contains(&clip.id) || clip.start_sec >= split_sec - 1e-6 {
                    clip.group_id = Some(migrated_gid.clone());
                }
            }
        }

        // 7. Dissolve single-member groups (only groups touched by this call). Only groups
        // newly created by this split dissolve; a user's original group that is left with one
        // member stays. Scan only the touched groups: a legitimate single-member original group
        // kept by an earlier split call must not be hit by a later global dissolve.
        let protected_original_groups: HashSet<&String> = affected_groups
            .iter()
            .filter_map(|gid_opt| gid_opt.as_ref())
            .collect();
        let mut involved_groups: HashSet<&String> = protected_original_groups.clone();
        for gid in right_group_map.values().flatten() {
            involved_groups.insert(gid);
        }
        let mut group_counts: HashMap<String, usize> = HashMap::new();
        for clip in &self.clips {
            if let Some(ref gid) = clip.group_id {
                *group_counts.entry(gid.clone()).or_default() += 1;
            }
        }

        for clip in &mut self.clips {
            if let Some(ref gid) = clip.group_id {
                if !involved_groups.contains(gid) {
                    continue;
                }
                if protected_original_groups.contains(gid) {
                    continue;
                }
                if group_counts.get(gid).copied().unwrap_or(0) < 2 {
                    clip.group_id = None;
                }
            }
        }
    }
}
