//! Clip state patching and channel-decision application.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::state::model::*;
use crate::state::ClipPolicy;

impl TimelineState {
    /// Applies an import channel decision, precomputed **outside the lock**, to the clip's
    /// active take. No decode, no IO; returns whether anything changed. The decision comes
    /// from `crate::channel_policy::precompute_decision`, which decodes: never call it
    /// while holding the lock.
    pub fn apply_channel_decision_to_clip(
        &mut self,
        clip_id: &str,
        resolution: crate::channel_policy::ChannelResolution,
    ) -> bool {
        let Some(clip) = self.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        if clip.takes.is_empty() {
            clip.sync_take_from_flat();
        }
        let Some(take) = clip.takes.first_mut() else {
            return false;
        };
        if !crate::channel_policy::apply_resolution(take, resolution).mode_changed {
            return false;
        }
        // Channel mode is part of the active take's projection; sync it after writing the
        // take or the next normalize/sync overwrites it with the old value.
        let take = take.clone();
        take.apply_to_clip(clip);
        true
    }

    /// Load boundary: clears **untrusted forged user seals** back to "undecided" and returns
    /// the number of cleared records. A `ORIGIN_USER` record without `chosen_mode` is forged
    /// (see docs); real user choices carry `chosen_mode` and are untouched.
    pub fn clear_untrusted_channel_seals(&mut self) -> usize {
        let mut cleared = 0usize;
        for clip in &mut self.clips {
            for take in &mut clip.takes {
                if take.channel_decision.is_some_and(
                    crate::channel_decision::ChannelDecisionRecord::is_untrusted_user_seal,
                ) {
                    take.channel_decision = None;
                    cleared += 1;
                }
            }
        }
        cleared
    }

    pub fn set_clip_state(
        &mut self,
        clip_id: &str,
        length_sec: Option<f64>,
        take_gain: Option<f32>,
        muted: Option<bool>,
        source_start_sec: Option<f64>,
        source_end_sec: Option<f64>,
        playback_rate: Option<f32>,
        reversed: Option<bool>,
        fade_in_sec: Option<f64>,
        fade_out_sec: Option<f64>,
        policy: ClipPolicy,
    ) {
        self.patch_clip_state(
            clip_id,
            ClipStatePatch {
                name: None,
                start_sec: None,
                length_sec,
                take_gain,
                muted,
                source_start_sec,
                source_end_sec,
                playback_rate,
                clip_playback_rate: None,
                reversed,
                loop_enabled: None,
                snap_offset_sec: None,
                fade_in_sec,
                fade_out_sec,
                fade_in_shape: None,
                fade_out_shape: None,
                fade_in_dir: None,
                fade_out_dir: None,
                fade_in_s: None,
                fade_out_s: None,
                auto_fade_in_sec: None,
                auto_fade_out_sec: None,
                color: None,
                formant_morph: None,
                channel_mode: None,
                host_group_id: None,
                item_gain: None,
            },
            policy,
        );
    }

    pub fn patch_clip_state(&mut self, clip_id: &str, patch: ClipStatePatch, policy: ClipPolicy) {
        let content_sync_patch = patch.clone();
        let mut end_sec: Option<f64> = None;
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == clip_id) {
            /*
             * "Sync edit all takes" source windows are **relative**: the pre-edit flat
             * projection and active take rate are needed to turn the patch's absolute write
             * into shifts of the other takes.
             */
            let before_source_start_sec = c.source_start_sec;
            let before_source_end_sec = c.source_end_sec;
            let before_active_take_rate = c
                .takes
                .get(c.active_take_index().min(c.takes.len().saturating_sub(1)))
                .map(|take| take.playback_rate)
                .filter(|rate| rate.is_finite() && *rate > 1e-6)
                .unwrap_or(1.0);
            if let Some(v) = patch.name {
                c.name = v;
            }
            if let Some(v) = patch.start_sec {
                c.start_sec = v.max(0.0);
            }
            if let Some(v) = patch.length_sec {
                c.length_sec = v.max(0.0);
            }
            if let Some(v) = patch.take_gain {
                // Take level: write the projection and sync into the active take (authoritative).
                c.gain = crate::gain::clamp_take_gain(v);
            }
            if let Some(v) = patch.item_gain {
                c.clip_gain = crate::gain::clamp_gain(v);
            }
            if let Some(v) = patch.muted {
                c.muted = v;
            }
            if let Some(v) = patch.source_start_sec {
                if v.is_finite() {
                    // Negative values are allowed (slip past the source start = leading silence).
                    // Keep a reasonable bound to avoid accidental extreme values.
                    c.source_start_sec = v.clamp(-1_000_000.0, 1_000_000.0);
                }
            }
            if let Some(v) = patch.source_end_sec {
                // Frontend contract: source_end < 0 is legal (a reversed clip's window anchors
                // at se; the whole window may lie below the media as silence). Clamping to 0
                // would make drags look fine and then jump after a backend snapshot.
                if v.is_finite() {
                    c.source_end_sec = v.clamp(-1_000_000.0, 1_000_000.0);
                }
            }
            if let Some(v) = patch.playback_rate {
                c.playback_rate = v.clamp(0.1, 10.0);
            }
            if let Some(v) = patch.clip_playback_rate {
                let next_clip_rate = v.clamp(0.1, 10.0);
                // A clip-level rate change only changes the multiplier: recompute the effective
                // rate from the active take's own rate (take rate untouched). With empty takes
                // (legacy flat data) the take rate is "effective rate / old multiplier".
                let old_clip_rate =
                    if c.clip_playback_rate.is_finite() && c.clip_playback_rate > 1e-6 {
                        c.clip_playback_rate
                    } else {
                        1.0
                    };
                let take_rate = if c.takes.is_empty() {
                    c.playback_rate / old_clip_rate
                } else {
                    c.active_take().playback_rate
                };
                let take_rate = if take_rate.is_finite() && take_rate > 1e-6 {
                    take_rate
                } else {
                    1.0
                };
                c.clip_playback_rate = next_clip_rate;
                c.playback_rate = next_clip_rate * take_rate;
                // If the request also carries a target effective rate, it wins; take rates are
                // derived from the new multiplier below so active / inactive takes agree.
                if let Some(v) = patch.playback_rate {
                    c.playback_rate = v.clamp(0.1, 10.0);
                }
            }
            if let Some(v) = patch.reversed {
                // Direction flip without an explicit source window (e.g. right-click "reverse"):
                // convert the new direction's anchor from the pre-flip consumption window, since
                // the non-anchored stored field may be stale and a bare boolean flip would jump.
                // Requests with explicit source_start/end (paste/import) use the caller's window.
                if c.reversed != v
                    && patch.source_start_sec.is_none()
                    && patch.source_end_sec.is_none()
                {
                    let rate = if c.playback_rate.is_finite() && c.playback_rate > 1e-6 {
                        c.playback_rate as f64
                    } else {
                        1.0
                    };
                    let span = c.length_sec.max(0.0) * rate;
                    let media_total = clip_source_media_duration_sec(c);
                    flip_direction_source_window(
                        v,
                        c.loop_enabled,
                        span,
                        media_total,
                        &mut c.source_start_sec,
                        &mut c.source_end_sec,
                    );
                }
                c.reversed = v;
            }
            if let Some(v) = patch.loop_enabled {
                c.loop_enabled = v;
            }
            // SnapOffset must stay in [0, length]. When trim/stretch changes the length without
            // a snap_offset, clamp the existing offset down, or an invisible "phantom snap
            // target" remains that other clips still snap to.
            match patch.snap_offset_sec {
                Some(v) if v.is_finite() => {
                    c.snap_offset_sec = v.clamp(0.0, c.length_sec.max(0.0));
                }
                _ if patch.length_sec.is_some() => {
                    c.snap_offset_sec = c.snap_offset_sec.clamp(0.0, c.length_sec.max(0.0));
                }
                _ => {}
            }
            if let Some(v) = patch.fade_in_sec {
                c.fade_in_sec = v.max(0.0);
            }
            if let Some(v) = patch.fade_out_sec {
                c.fade_out_sec = v.max(0.0);
            }
            if let Some(v) = patch.fade_in_shape {
                c.fade_in_shape = v;
            }
            if let Some(v) = patch.fade_out_shape {
                c.fade_out_shape = v;
            }
            if let Some(v) = patch.fade_in_dir {
                c.fade_in_dir = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_out_dir {
                c.fade_out_dir = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_in_s {
                c.fade_in_s = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_out_s {
                c.fade_out_s = clamp_fade_dir(v);
            }
            if let Some(v) = patch.auto_fade_in_sec {
                c.auto_fade_in_sec = v.max(0.0);
            }
            if let Some(v) = patch.auto_fade_out_sec {
                c.auto_fade_out_sec = v.max(0.0);
            }
            if let Some(v) = patch.color {
                c.color = v;
            }
            if let Some(v) = patch.formant_morph {
                c.formant_morph = Some(v);
            }
            // Channel mode: write the active projection first (authoritative, like gain /
            // reversed), then spread per "sync all takes" below.
            if let Some(v) = patch.channel_mode {
                c.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(v);
            }
            // "Sync edit all takes": content-level edits (source offset / rate / reverse / loop /
            // gain / channel mode) go to every take; container-level properties (position,
            // length, fades, color) stay clip-level.
            //
            // Source windows sync by relative shift: the patch's source_start/end is the active
            // take's **absolute** window, and writing it to other takes would erase their own
            // material position and window length. Take only the active "old -> new" shift,
            // scale it by each take's own rate and shift that take's window.
            if policy.sync_edits_across_takes {
                let clip_rate_for_sync =
                    if c.clip_playback_rate.is_finite() && c.clip_playback_rate > 1e-6 {
                        c.clip_playback_rate
                    } else {
                        1.0
                    };
                let clip_len_for_sync = c.length_sec;
                let active_reversed = c.reversed;
                let active_idx = if c.takes.is_empty() {
                    None
                } else {
                    Some(c.active_take_index().min(c.takes.len() - 1))
                };
                let source_edited = content_sync_patch.source_start_sec.is_some()
                    || content_sync_patch.source_end_sec.is_some();
                let delta_start = c.source_start_sec - before_source_start_sec;
                let delta_end = c.source_end_sec - before_source_end_sec;
                let has_start = delta_start.abs() > 1e-9;
                let has_end = delta_end.abs() > 1e-9;
                let slip = has_start && has_end;
                /*
                 * Single-edge trim shift -> which timeline edge was dragged.
                 * true = left edge; false = right edge; None = no shift / no source-window
                 * edit. When reversed, source fields mirror the timeline edges (same mapping
                 * as the frontend `resolveTrimSourceWindow`).
                 */
                let trim_edge_left = if source_edited && !slip {
                    if has_start {
                        Some(!active_reversed)
                    } else if has_end {
                        Some(active_reversed)
                    } else {
                        None
                    }
                } else {
                    None
                };
                for (idx, take) in c.takes.iter_mut().enumerate() {
                    // The active take gets its authoritative value from `sync_take_from_flat`
                    // below; flipping it here would flip its window twice.
                    if Some(idx) == active_idx {
                        continue;
                    }
                    let take_reversed_before = take.reversed;
                    let take_loop_before = take.loop_enabled;
                    let take_rate_before =
                        if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
                            take.playback_rate
                        } else {
                            1.0
                        };
                    if let Some(v) = content_sync_patch.take_gain {
                        take.gain = crate::gain::clamp_take_gain(v);
                    }
                    if let Some(v) = content_sync_patch.playback_rate {
                        take.playback_rate =
                            (v.clamp(0.1, 10.0) / clip_rate_for_sync).clamp(0.1, 10.0);
                    }
                    if source_edited && (has_start || has_end) {
                        let ratio = (take_rate_before / before_active_take_rate) as f64;
                        if slip {
                            take.source_start_sec += delta_start * ratio;
                            take.source_end_sec += delta_end * ratio;
                        } else if let Some(edge_left) = trim_edge_left {
                            // Loop right-edge trim changes only the length: the phase anchor
                            // fixes the left content (same math as the frontend trim).
                            if !(take_loop_before && !edge_left) {
                                let delta = (if has_start { delta_start } else { delta_end })
                                    * ratio
                                    * if take_reversed_before == active_reversed {
                                        1.0
                                    } else {
                                        -1.0
                                    };
                                if edge_left {
                                    if take_reversed_before {
                                        take.source_end_sec += delta;
                                    } else {
                                        take.source_start_sec += delta;
                                    }
                                } else if take_reversed_before {
                                    take.source_start_sec += delta;
                                } else {
                                    take.source_end_sec += delta;
                                }
                            }
                        }
                        if take_loop_before {
                            if let Some(duration) = clip_take_media_duration_sec(take)
                                .filter(|duration| duration.is_finite() && *duration > 1e-9)
                            {
                                take.source_start_sec = take.source_start_sec.rem_euclid(duration);
                                take.source_end_sec = take.source_end_sec.rem_euclid(duration);
                            }
                        }
                    }
                    if let Some(v) = content_sync_patch.reversed {
                        // Same as the flat projection: on a direction flip convert each take's
                        // window/anchor by its **own** combined consumption rate so consumed
                        // content is unchanged (takes differ; a bare boolean flip is wrong).
                        if take_reversed_before != v && !source_edited {
                            flip_take_playback_direction(
                                take,
                                clip_len_for_sync,
                                clip_rate_for_sync as f64,
                            );
                        }
                        take.reversed = v;
                    }
                    if let Some(v) = content_sync_patch.loop_enabled {
                        take.loop_enabled = v;
                    }
                    if let Some(v) = content_sync_patch.channel_mode {
                        take.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(v);
                    }
                }
            }
            /*
             * Repair a collapsed source window. It must run before `sync_take_from_flat`
             * (otherwise the take's collapsed value is written back to the clip) and on every
             * patch: it is one float comparison, and there is no single entry through which a
             * collapsed window gets written, so the common exit is the only safe place.
             */
            if c.normalize_source_window() {
                log::warn!(
                    "[clip] repaired a collapsed source window: id={} window=[{:.3},{:.3})",
                    c.id,
                    c.source_start_sec,
                    c.source_end_sec
                );
            }
            // The active projection is updated; write it back to the authoritative take.
            c.sync_take_from_flat();
            // An explicit channel-mode change stamps the "user decision" seal (auto scan never
            // rewrites it). It must come **after** `sync_take_from_flat`, which keeps the
            // existing record and would overwrite an earlier stamp.
            if patch.channel_mode.is_some() {
                let all_takes = policy.sync_edits_across_takes;
                c.seal_user_channel_mode(all_takes);
            }

            end_sec = Some(c.start_sec + c.length_sec);
        }

        if let Some(v) = end_sec {
            self.ensure_project_end_sec(v);
        }
    }

    pub fn patch_clips_state(&mut self, updates: &[BulkClipStatePatch], policy: ClipPolicy) {
        for update in updates {
            self.patch_clip_state(&update.clip_id, update.patch.clone(), policy);
        }
    }

    /// Repairs **all** collapsed source windows and returns the number fixed. Runs once when
    /// opening an old project (zero-width windows like `[99.211, 99.211)` are already on
    /// disk). Only clips are fixed, not takes: the clip window is the take's projection.
    pub fn normalize_clip_source_windows(&mut self) -> usize {
        let mut repaired = 0usize;
        for clip in &mut self.clips {
            if clip.normalize_source_window() {
                repaired = repaired.saturating_add(1);
            }
        }
        repaired
    }
}
