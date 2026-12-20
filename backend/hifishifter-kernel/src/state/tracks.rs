//! `TimelineState` track command layer: add, remove, move, clone, order, tree normalization,
//! selection, and root-track resolution / gain computation.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/tracks.md

use super::model::*;
use std::collections::HashMap;

/// Effective output state of one track (parent-chain gain, mute and solo resolved).
///
/// The single source of truth for how fader/mute/solo affect sound: playback snapshot,
/// offline mixdown and MIDI audition must all read from the same result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackOutputGain {
    /// Linear gain: per-node clamped factors multiplied along the parent chain.
    pub gain: f32,
    /// Final mute after parent-chain mute and solo rules are merged.
    pub muted: bool,
    /// When the project has any solo: whether this track is in a soloed branch.
    pub solo_ok: bool,
}

/// Computes the effective output state of every track.
///
/// Rules match the audio engine's historical behavior exactly:
/// - gain multiplies along the parent chain (folder faders chain naturally);
/// - a muted ancestor mutes the track;
/// - with any solo, only soloed branches are audible, and solo overrides self/ancestor mute.
pub fn compute_track_output_gains(tracks: &[Track]) -> HashMap<String, TrackOutputGain> {
    let by_id: HashMap<&str, &Track> = tracks.iter().map(|t| (t.id.as_str(), t)).collect();
    let any_solo = tracks.iter().any(|t| t.solo);
    let mut out = HashMap::with_capacity(tracks.len());

    for track in tracks {
        let mut gain = 1.0f32;
        let mut muted = false;
        let mut soloed = false;
        let mut cursor = Some(track.id.as_str());
        let mut safety = 0usize;
        while let Some(id) = cursor {
            let Some(node) = by_id.get(id) else {
                break;
            };
            gain *= crate::gain::clamp_gain(node.volume);
            muted |= node.muted;
            soloed |= node.solo;
            cursor = node.parent_id.as_deref();
            safety += 1;
            if safety > 2048 {
                break;
            }
        }
        out.insert(
            track.id.clone(),
            TrackOutputGain {
                gain,
                muted: if any_solo && soloed { false } else { muted },
                solo_ok: !any_solo || soloed,
            },
        );
    }
    out
}

impl TimelineState {
    pub(super) fn root_track_kind(&self, root_track_id: &str) -> SynthPipelineKind {
        self.tracks
            .iter()
            .find(|track| track.id == root_track_id)
            .map(|track| SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
            .unwrap_or(SynthPipelineKind::WorldVocoder)
    }

    pub fn resolve_root_track_id(&self, track_id: &str) -> Option<String> {
        if track_id.trim().is_empty() {
            return None;
        }
        let mut cur = track_id.to_string();
        let mut safety = 0;
        loop {
            let parent = self
                .tracks
                .iter()
                .find(|t| t.id == cur)
                .and_then(|t| t.parent_id.clone());
            match parent {
                Some(p) if !p.trim().is_empty() => {
                    cur = p;
                }
                _ => return Some(cur),
            }
            safety += 1;
            if safety > 2048 {
                return Some(cur);
            }
        }
    }

    /// Builds the `track_id -> root_track_id` map in one pass.
    ///
    /// Must stay equivalent to [`Self::resolve_root_track_id`] (unknown ids map to
    /// themselves); see the docs page for why and for cycle handling.
    pub fn root_track_map(&self) -> HashMap<&str, &str> {
        let by_id: HashMap<&str, &Track> = self.tracks.iter().map(|t| (t.id.as_str(), t)).collect();
        let mut roots: HashMap<&str, &str> = HashMap::with_capacity(self.tracks.len());
        for track in &self.tracks {
            // Walk up the parent chain; every node on the path is written to the map
            // (sharing one root), so the whole build is O(tracks), not O(tracks x depth).
            let mut path: Vec<&str> = Vec::new();
            let mut cur = track.id.as_str();
            let root = loop {
                if let Some(&known) = roots.get(cur) {
                    break known;
                }
                if path.contains(&cur) {
                    break cur;
                }
                path.push(cur);
                match by_id.get(cur).and_then(|t| t.parent_id.as_deref()) {
                    // The parent need not exist: `resolve_root_track_id` returns the missing
                    // parent's id, not the child's. Replicate exactly, or params attach to
                    // a different root.
                    Some(parent) if !parent.trim().is_empty() => {
                        cur = parent;
                    }
                    _ => break cur,
                }
            };
            for id in path {
                roots.insert(id, root);
            }
        }
        roots
    }

    /// Effective fader gain: multiplied along the parent chain (same as the volume part of
    /// the renderer's `compute_track_gains`). Used by REAPER envelope export
    /// ("absolute = chain gain x curve") and the import-side division.
    pub fn effective_track_volume(&self, track_id: &str) -> f32 {
        let mut gain = 1.0f32;
        let mut cur: Option<String> = Some(track_id.to_string());
        let mut safety = 0usize;
        while let Some(id) = cur {
            let Some(node) = self.tracks.iter().find(|t| t.id == id) else {
                break;
            };
            gain *= crate::gain::clamp_gain(node.volume);
            cur = node.parent_id.clone();
            safety += 1;
            if safety > 256 {
                break;
            }
        }
        gain
    }

    /// Single source of truth for track order: `tracks` Vec order == UI display order
    /// (tree DFS).
    ///
    /// - sibling sort key = (order, pre-normalization Vec index), stable for legacy data;
    /// - orphans (missing parent), cycles and over-deep chains (>64 levels) become roots;
    /// - afterwards each `order` is the 0-based sibling index and `next_track_order`
    ///   is `tracks.len() + 1`.
    ///
    /// Every entry point that changes the track set / hierarchy / order must call this once
    /// at the end; consumers then read Vec order directly instead of sorting by `order`.
    /// Merges externally imported tracks (shared by REAPER / VocalShifter import and
    /// clipboard paste): their order is set to the current root count so they sort after
    /// existing roots, then `normalize_track_vec` rewrites all sibling indices. A single
    /// entry point keeps the merge rules from diverging.
    pub fn append_imported_tracks(&mut self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let root_base = self.tracks.iter().filter(|t| t.parent_id.is_none()).count() as i32;
        for mut track in tracks {
            track.order = root_base;
            self.tracks.push(track);
        }
        self.normalize_track_vec();
    }

    pub fn normalize_track_vec(&mut self) {
        let total = self.tracks.len();
        if total == 0 {
            return;
        }

        // 1) Sibling groups: parent_id -> pre-normalization Vec indices.
        let mut children_of: HashMap<Option<String>, Vec<usize>> = HashMap::new();
        for (idx, t) in self.tracks.iter().enumerate() {
            children_of
                .entry(t.parent_id.clone())
                .or_default()
                .push(idx);
        }
        // 2) Sibling sort key = (order, pre-normalization Vec index).
        for siblings in children_of.values_mut() {
            siblings.sort_by_key(|&idx| (self.tracks[idx].order, idx));
        }

        // 3) Roots = empty parent + orphans (parent points to a missing track).
        //    An orphan's dangling parent_id is repaired to None so it joins the DFS as a
        //    real root; otherwise normalize, visual_track_ids and build_track_payload
        //    would each order it differently. (Cyclic / over-deep tracks fall back to
        //    roots after the DFS.)
        let mut roots: Vec<usize> = children_of
            .get(&None::<String>)
            .cloned()
            .unwrap_or_default();
        let mut orphan_indices: Vec<usize> = Vec::new();
        for (idx, t) in self.tracks.iter().enumerate() {
            if let Some(pid) = t.parent_id.as_deref() {
                if !self.tracks.iter().any(|p| p.id == pid) {
                    orphan_indices.push(idx);
                }
            }
        }
        roots.extend_from_slice(&orphan_indices);
        roots.sort_by_key(|&idx| (self.tracks[idx].order, idx));
        roots.dedup();
        for &idx in &orphan_indices {
            self.tracks[idx].parent_id = None;
        }

        let mut new_vec: Vec<Track> = Vec::with_capacity(total);
        let mut visited = vec![false; total];
        let mut sibling_rank: HashMap<Option<String>, i32> = HashMap::new();

        fn walk(
            idx: usize,
            depth: u32,
            tracks: &[Track],
            children_of: &HashMap<Option<String>, Vec<usize>>,
            visited: &mut [bool],
            sibling_rank: &mut HashMap<Option<String>, i32>,
            out: &mut Vec<Track>,
        ) {
            if depth > 64 || visited[idx] {
                return;
            }
            visited[idx] = true;
            let mut track = tracks[idx].clone();
            // Sibling indices are assigned in DFS visit order (children of one parent are
            // visited consecutively, so a per-parent counter suffices).
            let rank = sibling_rank.entry(track.parent_id.clone()).or_insert(0);
            track.order = *rank;
            *rank += 1;
            out.push(track);
            if depth < 64 {
                let child_key = tracks[idx].id.clone();
                if let Some(children) = children_of.get(&Some(child_key)) {
                    for &child in children {
                        walk(
                            child,
                            depth + 1,
                            tracks,
                            children_of,
                            visited,
                            sibling_rank,
                            out,
                        );
                    }
                }
            }
        }

        for root in roots {
            walk(
                root,
                0,
                &self.tracks,
                &children_of,
                &mut visited,
                &mut sibling_rank,
                &mut new_vec,
            );
        }
        // Fallback: unreachable tracks (cycles, over-deep) are appended as roots by
        // (order, original index). Dangling refs are repaired the same way, flattening
        // unreachable subtrees into independent roots.
        let mut leftovers: Vec<usize> = (0..total).filter(|&idx| !visited[idx]).collect();
        leftovers.sort_by_key(|&idx| (self.tracks[idx].order, idx));
        for &idx in &leftovers {
            self.tracks[idx].parent_id = None;
        }
        for idx in leftovers {
            walk(
                idx,
                0,
                &self.tracks,
                &children_of,
                &mut visited,
                &mut sibling_rank,
                &mut new_vec,
            );
        }

        self.tracks = new_vec;
        self.next_track_order = self.tracks.len() as i32 + 1;
    }

    /// Inserts `track_id` at `target_index` among its siblings (0-based, excluding itself;
    /// matches the frontend `computeDropSpec`): rewrites sibling order, normalizes, and
    /// physically reorders the Vec.
    fn place_track_among_siblings(&mut self, track_id: &str, target_index: usize) {
        let parent_id = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .and_then(|t| t.parent_id.clone());
        let own_idx = match self.tracks.iter().position(|t| t.id == track_id) {
            Some(idx) => idx,
            None => return,
        };
        // Siblings (excluding self), stably sorted by current display order (order, Vec index).
        let mut siblings: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|&(_, t)| t.parent_id == parent_id && t.id != track_id)
            .map(|(idx, _)| idx)
            .collect();
        siblings.sort_by_key(|&idx| (self.tracks[idx].order, idx));
        let target_index = target_index.min(siblings.len());
        siblings.insert(target_index, own_idx);
        for (rank, idx) in siblings.iter().enumerate() {
            self.tracks[*idx].order = rank as i32;
        }
        self.normalize_track_vec();
    }

    pub fn add_track(
        &mut self,
        name: Option<String>,
        parent_track_id: Option<String>,
        index: Option<usize>,
    ) -> String {
        let id = new_id("track");
        let order = self.next_track_order;
        self.next_track_order += 1;

        // palette[0] is gray (initial Main track color); later tracks cycle
        // blue -> purple -> ... -> red -> gray -> ...
        let color = track_palette_color(self.tracks.len());

        let track = Track {
            id: id.clone(),
            name: name.unwrap_or_else(|| "Track".to_string()),
            parent_id: parent_track_id,
            order,
            muted: false,
            solo: false,
            volume: 1.0,

            compose_enabled: false,
            pitch_analysis_algo: PitchAnalysisAlgo::default(),
            color,
        };
        self.tracks.push(track);

        // Normalize: rewrite `order` as sibling index and reorder the Vec in DFS display
        // order. With an explicit insert position, place the sibling index there first.
        if let Some(i) = index {
            self.place_track_among_siblings(&id, i);
        } else {
            self.normalize_track_vec();
        }

        self.selected_track_id = Some(id.clone());
        id
    }

    /// Builds a whole track subtree in one batch and returns the new track ids (by input
    /// index). Parents must precede children (DFS pre-order), or a `parent_index` pointing
    /// at a not-yet-created entry is treated as a root. `insert_index` is the root-level
    /// target of the first root; later roots follow it. See the docs page for rationale.
    pub fn add_track_tree(
        &mut self,
        nodes: &[TrackTreeNode],
        insert_index: Option<usize>,
    ) -> Vec<String> {
        let mut ids: Vec<String> = Vec::with_capacity(nodes.len());
        let mut root_indices: Vec<usize> = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            let id = new_id("track");
            let order = self.next_track_order;
            self.next_track_order += 1;
            let parent_id = match node.parent_index {
                Some(parent) if parent < index => ids.get(parent).cloned(),
                _ => None,
            };
            if parent_id.is_none() {
                root_indices.push(index);
            }
            let color = track_palette_color(self.tracks.len());
            self.tracks.push(Track {
                id: id.clone(),
                name: node.name.clone(),
                parent_id,
                order,
                muted: false,
                solo: false,
                volume: 1.0,
                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color,
            });
            ids.push(id);
        }

        // Normalize once. Roots currently sit at the end in input order.
        self.normalize_track_vec();

        // Root-level placement: insert the roots in order starting at `insert_index`.
        if let Some(base) = insert_index {
            for (offset, node_index) in root_indices.iter().enumerate() {
                let id = ids[*node_index].clone();
                self.place_track_among_siblings(&id, base + offset);
            }
        }

        // Select the first root; `add_track` would select the last-created (usually a child).
        if let Some(first_root) = root_indices.first() {
            self.selected_track_id = Some(ids[*first_root].clone());
        }
        ids
    }

    /// Clones a track:
    /// - child track: new child (same parent) with all clips cloned;
    /// - root track: whole group (root + descendants) with all clips + params_by_root_track.
    ///
    /// The clone goes right after the source in display order; sibling indices and Vec
    /// order are rewritten by `normalize_track_vec`.
    pub fn duplicate_track(&mut self, track_id: &str) -> Vec<String> {
        use std::collections::HashMap;

        let source = match self.tracks.iter().find(|t| t.id == track_id) {
            Some(t) => t.clone(),
            None => return vec![],
        };

        let is_root = source.parent_id.is_none();

        if is_root {
            // -- Root track: collect the whole subtree --
            let mut all_ids = vec![track_id.to_string()];
            let mut idx = 0;
            while idx < all_ids.len() {
                let cur = all_ids[idx].clone();
                for child in self
                    .tracks
                    .iter()
                    .filter(|t| t.parent_id.as_deref() == Some(cur.as_str()))
                    .map(|t| t.id.clone())
                    .collect::<Vec<_>>()
                {
                    all_ids.push(child);
                }
                idx += 1;
                if idx > 4096 {
                    break;
                }
            }

            // old_id -> new_id map
            let id_map: HashMap<String, String> = all_ids
                .iter()
                .map(|old| (old.clone(), new_id("track")))
                .collect();

            let mut new_track_ids = Vec::new();

            // Clone tracks. `order` is copied as-is; normalization rewrites it.
            for old_id in &all_ids {
                let src_track = match self.tracks.iter().find(|t| &t.id == old_id) {
                    Some(t) => t,
                    None => continue,
                };
                let new_tid = id_map[old_id].clone();
                let new_parent = src_track
                    .parent_id
                    .as_ref()
                    .and_then(|pid| id_map.get(pid))
                    .cloned();

                let mut cloned = src_track.clone();
                cloned.id = new_tid.clone();
                cloned.parent_id = new_parent;
                cloned.order = src_track.order;
                // Root track name gets a " (Copy)" suffix
                if old_id == track_id {
                    cloned.name = format!("{} (Copy)", cloned.name);
                }
                self.tracks.push(cloned);
                new_track_ids.push(new_tid);
            }

            // Clone all clips
            let clips_to_clone: Vec<Clip> = self
                .clips
                .iter()
                .filter(|c| all_ids.contains(&c.track_id))
                .cloned()
                .collect();
            for clip in clips_to_clone {
                let new_cid = new_id("clip");
                let new_tid = id_map[&clip.track_id].clone();
                let mut cloned = clip;
                cloned.id = new_cid;
                cloned.track_id = new_tid;
                self.clips.push(cloned);
            }

            // Clone params_by_root_track
            let new_root_id = id_map[track_id].clone();
            if let Some(params) = self.params_by_root_track.get(track_id).cloned() {
                self.params_by_root_track
                    .insert(new_root_id.clone(), params);
            }

            // Insert the cloned root right after the source root (Vec order == display order).
            let source_rank = self
                .tracks
                .iter()
                .take_while(|t| t.id != track_id)
                .filter(|t| t.parent_id.is_none())
                .count();
            self.place_track_among_siblings(&new_root_id, source_rank + 1);

            self.selected_track_id = Some(new_root_id);
            new_track_ids
        } else {
            // -- Child track: clone one track + its clips --
            // Source position in the sibling display sequence (Vec order).
            let parent_id = source.parent_id.clone();
            let source_rank = self
                .tracks
                .iter()
                .filter(|t| t.parent_id == parent_id)
                .position(|t| t.id == track_id)
                .unwrap_or(0);

            let new_tid = new_id("track");

            let mut cloned = source.clone();
            cloned.id = new_tid.clone();
            cloned.name = format!("{} (Copy)", cloned.name);
            cloned.order = source.order;
            self.tracks.push(cloned);

            // Clone clips
            let clips_to_clone: Vec<Clip> = self
                .clips
                .iter()
                .filter(|c| c.track_id == track_id)
                .cloned()
                .collect();
            for clip in clips_to_clone {
                let new_cid = new_id("clip");
                let mut cloned = clip;
                cloned.id = new_cid;
                cloned.track_id = new_tid.clone();
                self.clips.push(cloned);
            }

            // Insert right after the source track (sibling index rewrite + normalize).
            self.place_track_among_siblings(&new_tid, source_rank + 1);

            self.selected_track_id = Some(new_tid.clone());
            vec![new_tid]
        }
    }

    /// Clones a track and places the clone subtree at a target (parent + sibling index).
    ///
    /// Used for header drags with the "copy" modifier: same cloning as `duplicate_track`,
    /// then the clone is moved to the drop position. The target is computed against the
    /// tree without the dragged source (frontend `computeDropSpec`), so no self-nesting cycle.
    pub fn duplicate_track_to(
        &mut self,
        track_id: &str,
        parent_track_id: Option<String>,
        target_index: usize,
    ) -> Vec<String> {
        let new_ids = self.duplicate_track(track_id);
        if let Some(new_root) = new_ids.first().cloned() {
            self.move_track(&new_root, target_index, parent_track_id);
        }
        new_ids
    }

    fn reorder_siblings(&mut self, track_id: &str, target_index: usize) {
        // Rewrite sibling indices + physically reorder the Vec (see normalize_track_vec).
        self.place_track_among_siblings(track_id, target_index);
    }

    pub fn remove_track(&mut self, track_id: &str) {
        // Guard: refuse to delete the last remaining root track.
        let target = self.tracks.iter().find(|t| t.id == track_id);
        let is_root = target.is_some_and(|t| t.parent_id.is_none());
        if is_root {
            let root_count = self.tracks.iter().filter(|t| t.parent_id.is_none()).count();
            if root_count <= 1 {
                return;
            }
        }

        // BFS-collect the tracks to delete and all their descendants.
        let mut to_remove = vec![track_id.to_string()];
        let mut idx = 0;
        while idx < to_remove.len() {
            let cur = to_remove[idx].clone();
            for child in self
                .tracks
                .iter()
                .filter(|t| t.parent_id.as_deref() == Some(cur.as_str()))
                .map(|t| t.id.clone())
                .collect::<Vec<_>>()
            {
                to_remove.push(child);
            }
            idx += 1;
        }

        // Remove clips belonging to the removed tracks.
        let remove_set: std::collections::HashSet<&str> =
            to_remove.iter().map(|s| s.as_str()).collect();
        self.clips
            .retain(|c| !remove_set.contains(c.track_id.as_str()));

        self.tracks.retain(|t| !remove_set.contains(t.id.as_str()));

        if self.selected_track_id.as_deref() == Some(track_id) {
            self.selected_track_id = self.tracks.first().map(|t| t.id.clone());
        }
        if let Some(cid) = self.selected_clip_id.clone() {
            if !self.clips.iter().any(|c| c.id == cid) {
                self.selected_clip_id = None;
            }
        }
        // Close sibling-index gaps; keeps the "Vec order == display order" invariant.
        self.normalize_track_vec();
    }

    pub fn move_track(
        &mut self,
        track_id: &str,
        target_index: usize,
        parent_track_id: Option<String>,
    ) {
        // Cycle/existence check: the parent must exist and not be track_id or its descendant;
        // otherwise parent-chain walks (e.g. recursive export DFS) overflow the stack and the
        // bad data persists in undo history and saved files.
        if let Some(ref pid) = parent_track_id {
            if pid == track_id {
                return;
            }
            if !self.tracks.iter().any(|t| t.id == *pid) {
                return;
            }
            let mut cursor = pid.clone();
            let mut safety = 0;
            loop {
                let next = self
                    .tracks
                    .iter()
                    .find(|t| t.id == cursor)
                    .and_then(|t| t.parent_id.clone());
                match next {
                    Some(p) => {
                        if p == track_id {
                            // pid is inside track_id's subtree -> would form a cycle; reject.
                            return;
                        }
                        cursor = p;
                    }
                    None => break,
                }
                safety += 1;
                if safety > self.tracks.len() {
                    // Existing data already has a cycle; reject as well.
                    return;
                }
            }
        }
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            t.parent_id = parent_track_id;
        }
        // Sibling insert + Vec normalization (including display position under the new parent).
        self.reorder_siblings(track_id, target_index);
    }

    pub fn set_track_state(
        &mut self,
        track_id: &str,
        muted: Option<bool>,
        solo: Option<bool>,
        volume: Option<f32>,
        compose_enabled: Option<bool>,
        pitch_analysis_algo: Option<PitchAnalysisAlgo>,
        color: Option<String>,
        name: Option<String>,
    ) {
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            if let Some(v) = muted {
                t.muted = v;
            }
            if let Some(v) = solo {
                t.solo = v;
            }
            if let Some(v) = volume {
                t.volume = crate::gain::clamp_gain(v);
            }

            if let Some(v) = compose_enabled {
                t.compose_enabled = v;
            }
            if let Some(v) = pitch_analysis_algo {
                t.pitch_analysis_algo = v;
            }
            if let Some(v) = color {
                t.color = v;
            }
            if let Some(v) = name {
                let trimmed = v.trim().to_string();
                if !trimmed.is_empty() {
                    t.name = trimmed;
                }
            }
        }
    }

    pub fn select_track(&mut self, track_id: &str) {
        if self.tracks.iter().any(|t| t.id == track_id) {
            self.selected_track_id = Some(track_id.to_string());
        }
    }

    /// DFS visual order matching build_track_payload (top-to-bottom track ids).
    pub(super) fn visual_track_ids(&self) -> Vec<String> {
        let mut by_parent: HashMap<Option<String>, Vec<&Track>> = HashMap::new();
        for t in &self.tracks {
            by_parent.entry(t.parent_id.clone()).or_default().push(t);
        }
        for group in by_parent.values_mut() {
            group.sort_by_key(|t| t.order);
        }

        let mut out: Vec<String> = Vec::with_capacity(self.tracks.len());
        fn walk(
            t: &Track,
            by_parent: &HashMap<Option<String>, Vec<&Track>>,
            out: &mut Vec<String>,
        ) {
            out.push(t.id.clone());
            if let Some(children) = by_parent.get(&Some(t.id.clone())) {
                for child in children {
                    walk(child, by_parent, out);
                }
            }
        }
        if let Some(roots) = by_parent.get(&None) {
            for root in roots {
                walk(root, &by_parent, &mut out);
            }
        }
        out
    }
}
