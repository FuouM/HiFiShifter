//! Read-only host metadata of real takes; native marker units/slopes are unverified and are not
//! used as kernel render coordinates.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/geometry.md

/// Whether two host/ARA floating-point quantities are compatible. The single global criterion
/// (binding, planning, write-back and clipboard share it); relative tolerance plus an absolute
/// floor. It only forwards to `hifishifter_kernel::host_value::compatible`, the one threshold.
pub(crate) fn host_value_compatible(a: f64, b: f64) -> bool {
    hifishifter_kernel::host_value::compatible(a, b)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostStretchMarker {
    pub item_position_raw: f64,
    pub source_position_raw: f64,
    pub slope_raw: f64,
}

/// Ordinary fades stay with the host; legacy shape/dir and the two 7.81 parameters are kept
/// faithfully and separately.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostClipGeometry {
    pub item_id: String,
    pub take_id: String,
    pub start_sec: f64,
    pub source_start_sec: f64,
    pub duration_sec: f64,
    /// Item snap offset in seconds, only for GUI geometry write-back; not used for source PCM or
    /// audio rendering.
    pub snap_offset_sec: f64,
    pub playback_rate: f64,
    /// The **raw signed** host `D_PLAYRATE`. The sign is kept because REAPER expresses reversal two
    /// ways (negative rate, or the `SECTION` `MODE` reverse bit) and the standalone app's rule is
    /// `play_rate < 0 || section_mode_reversed`; dropping the sign would silently render forward.
    /// `playback_rate` stays the magnitude for direction-independent consumers.
    pub play_rate_signed: f64,
    /// The host-reported **direction** (`PCM_Source_GetSectionInfo` revOut **or** negative rate).
    pub reversed: bool,
    /// SECTION bounds (`offset` / `length`) from `PCM_Source_GetSectionInfo`; input of the shared
    /// solve (`hifishifter_kernel::take_geometry`). `None` when unreadable.
    pub section: Option<hifishifter_kernel::take_geometry::SourceSection>,
    pub preserve_pitch: bool,
    pub channel_mode: i32,
    pub take_pitch: f64,
    pub item_timebase: i32,
    pub auto_stretch: bool,
    /// Host B_MUTE including item-solo override: the effective playback state, not the raw switch.
    pub muted: bool,
    /// Host item volume, only for the GUI/native write port; never bake host gain again onto ARA
    /// source PCM.
    pub item_gain: f64,
    /// REAPER item I_GROUPID, 0 = ungrouped; not the same as HFS's private groupId string.
    pub group_id: i32,
    /// Take volume with its sign polarity preserved; GUI item-volume edits do not change it.
    pub take_gain: f64,
    pub markers: Vec<HostStretchMarker>,
    pub fade_in_sec: f64,
    pub fade_out_sec: f64,
    pub fade_in_shape: f64,
    pub fade_out_shape: f64,
    pub fade_in_dir: f64,
    pub fade_out_dir: f64,
    pub fade_in_dir_new: f64,
    pub fade_out_dir_new: f64,
    pub fade_in_dir2_new: f64,
    pub fade_out_dir2_new: f64,
    /// The official version decides the axis semantics; when unreadable, never report old shape as
    /// a 7.81 curve.
    pub fade_axes_v2: Option<bool>,
    /// Auto-crossfade length (seconds) of the **plugin model**. The plugin is the only fade
    /// authority; the host `*_AUTO` fields are derived values. On read: if the plugin wrote this
    /// item this session use its recorded value (`NativeHost::auto_fade_intent`), else (cold load)
    /// seed from the host value so existing crossfades are kept.
    pub auto_fade_in_sec: f64,
    pub auto_fade_out_sec: f64,
    /// **Mirror reading** of host `D_FADEINLEN_AUTO`: diagnostics and drift comparison only, never
    /// the model (the mismatch is a useful fact but not user intent; it also drives self-healing).
    pub auto_fade_in_sec_host: f64,
    pub auto_fade_out_sec_host: f64,
    /// Host item `B_LOOPSRC` ("loop source"): an **item**-level property (same source as the RPP
    /// `LOOP` line), matching the kernel's `Clip.loop_enabled` (wrap modulo the whole media; the
    /// plugin's materialised PCM is the whole source). Unreadable => `false`, the safe default
    /// (same discipline as `reversed`): losing a wrap never points content elsewhere.
    pub loop_source: bool,
    /// Take source file path (`GetMediaSourceFileName`); `None` when unreadable. Fallback identity
    /// for media grafting (same file, different take GUID).
    pub source_file_name: Option<String>,
    /// Total source duration of the take (seconds, `GetMediaSourceLength`); `None` when unreadable.
    /// The inventory layer reads it itself: the reversed mirror axis and the loop wrap period need
    /// it, and the ARA reading requires the item to be claimed by a region, which fails right after
    /// the host drags an item out of the region range (loop period degraded to the clip length).
    pub source_length_sec: Option<f64>,
}

/// This key comes from the one real assignment; the GUID is never used to search for or guess
/// the ARA correspondence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BoundHostGeometry {
    pub region_key: u64,
    pub geometry: HostClipGeometry,
}

/// Host fact snapshot that ARA **does not provide** but that changes the render result (the
/// render-relevant subset of `ara::mapping::LOST_FIELDS`). Per **item GUID**, separate from the
/// per-region `HostClipGeometry` so "UI geometry changed" and "render input changed" do not
/// pollute each other. Any change advances `DocumentSession::render_epoch`, invalidating
/// `PreparedVersion` and the workspace projection fingerprint: the **only** path from "host
/// changed" to "plugin re-renders".
#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RenderFacts {
    pub items: std::collections::BTreeMap<String, RenderItemFacts>,
}

/// Render-relevant host facts of one item, from two sources: the first three fields (`reversed`
/// / `loop_enabled` / `channel_mode`) are what ARA cannot express and only the native extension
/// gives; the last three (`timestretch` / `content_fade_head` / `content_fade_tail`) come from
/// the ARA region itself. They share one struct because they act alike (change the render, must
/// advance `render_epoch`); register every such input here.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RenderItemFacts {
    /// Direction (revOut of `PCM_Source_GetSectionInfo`); unreadable => forward. **Native only.**
    pub reversed: bool,
    /// Loop source (`B_LOOPSRC`, item level). **Native only.**
    pub loop_enabled: bool,
    /// Channel mode (`I_CHANMODE`). **Native only.**
    pub channel_mode: i32,
    /// Whether the host really enabled time stretching (`ARAPlaybackRegion::isTimestretchEnabled`).
    /// **ARA.**
    pub timestretch: bool,
    /// Whether the range head has a content-based fade. **ARA.**
    pub content_fade_head: bool,
    /// Whether the range tail has a content-based fade. **ARA.**
    pub content_fade_tail: bool,
}

impl RenderFacts {
    /// Builds the whole table from (item id, facts) pairs, **for test fixtures only**. Production
    /// must use [`Self::merge_native_fields`] / [`Self::merge_ara_fields`], the only correct way
    /// for two writers to share one table.
    #[cfg(test)]
    pub(crate) fn from_items<I>(items: I) -> Self
    where
        I: IntoIterator<Item = (String, RenderItemFacts)>,
    {
        Self {
            items: items.into_iter().collect(),
        }
    }

    /// Updates only the **three fields the native extension provides** (direction / loop source /
    /// channel mode); never a whole-entry replace, or two writers reset each other every round.
    /// `drop_missing` is the complete key set this writer owns this round: given => converge to it,
    /// `None` => upsert only, never delete.
    pub(crate) fn merge_native_fields<I>(
        &mut self,
        incoming: I,
        drop_missing: Option<&std::collections::BTreeSet<String>>,
    ) -> bool
    where
        I: IntoIterator<Item = (String, bool, bool, i32)>,
    {
        let mut changed = false;
        for (identity, reversed, loop_enabled, channel_mode) in incoming {
            let entry = self.items.entry(identity).or_default();
            if entry.reversed != reversed
                || entry.loop_enabled != loop_enabled
                || entry.channel_mode != channel_mode
            {
                entry.reversed = reversed;
                entry.loop_enabled = loop_enabled;
                entry.channel_mode = channel_mode;
                changed = true;
            }
        }
        if let Some(owned) = drop_missing {
            changed |= self.retain_owned(owned);
        }
        changed
    }

    /// Updates only the **three fields ARA provides** (time stretch / head and tail content fades);
    /// the others keep last round's value. Symmetric to [`Self::merge_native_fields`].
    pub(crate) fn merge_ara_fields<I>(
        &mut self,
        incoming: I,
        drop_missing: Option<&std::collections::BTreeSet<String>>,
    ) -> bool
    where
        I: IntoIterator<Item = (String, bool, bool, bool)>,
    {
        let mut changed = false;
        for (identity, timestretch, head, tail) in incoming {
            let entry = self.items.entry(identity).or_default();
            if entry.timestretch != timestretch
                || entry.content_fade_head != head
                || entry.content_fade_tail != tail
            {
                entry.timestretch = timestretch;
                entry.content_fade_head = head;
                entry.content_fade_tail = tail;
                changed = true;
            }
        }
        if let Some(owned) = drop_missing {
            changed |= self.retain_owned(owned);
        }
        changed
    }

    /// Converges to an explicit key set: entries outside this writer's key space are deleted
    /// (deletion counts as a change).
    fn retain_owned(&mut self, owned: &std::collections::BTreeSet<String>) -> bool {
        let before = self.items.len();
        self.items.retain(|identity, _| owned.contains(identity));
        self.items.len() != before
    }
}
/// One host inventory row -> the item row the assembler understands. A pure translation with no
/// judgement (assembly decides "which clips", the inventory says "what is in the host"; welding
/// them together made one item drawn as two clips). An item without takes still yields a row from
/// `UiItem::geometry` (this instance's authoritative take geometry), or the clip would show as
/// "offset pending".
pub(crate) fn item_row_from_host(
    item: &crate::host::UiItem,
    track_id: &str,
) -> hifishifter_kernel::editor::assembly::ItemRow {
    use hifishifter_kernel::editor::assembly::{ItemRow, TakeRow};
    use hifishifter_kernel::take_geometry::TakeGeometry;
    let take_of =
        |geometry: &HostClipGeometry,
         name: &str,
         active: bool,
         reversed: bool,
         midi_take: Option<hifishifter_kernel::midi_take::MidiTakeData>| TakeRow {
            id: geometry.take_id.clone(),
            name: name.to_string(),
            active,
            geometry: TakeGeometry {
                start_offset_sec: geometry.source_start_sec,
                item_length_sec: geometry.duration_sec,
                play_rate_signed: geometry.play_rate_signed,
                // The host's own total source length wins (independent of ARA claiming); `None` when
                // unreadable, then the assembler fills it from the ARA side.
                media_duration_sec: geometry.source_length_sec,
                section: geometry.section,
                reversed: Some(reversed),
                loop_enabled: geometry.loop_source,
            },
            channel_mode: geometry.channel_mode,
            midi_take,
        };
    let mut takes: Vec<TakeRow> = item
        .takes
        .iter()
        .map(|take| {
            take_of(
                &take.geometry,
                &take.name,
                take.active,
                take.reversed,
                take.midi.as_ref().map(|snapshot| snapshot.data.clone()),
            )
        })
        .collect();
    // The take bound to this instance wins (under take FX it is `parent(2)`, not the active take).
    let bound_take = item.bound_take.as_deref().and_then(|guid| {
        item.takes
            .iter()
            .position(|take| take.geometry.take_id == guid)
    });
    let active_take = bound_take.or_else(|| item.takes.iter().position(|take| take.active));
    if takes.is_empty() {
        takes.push(take_of(
            &item.geometry,
            &item.name,
            true,
            item.geometry.reversed,
            None,
        ));
    }
    ItemRow {
        guid: item.geometry.item_id.clone(),
        track_id: track_id.to_string(),
        name: item.name.clone(),
        start_sec: item.geometry.start_sec,
        length_sec: item.geometry.duration_sec,
        takes,
        active_take: active_take.unwrap_or(0),
        loop_source: item.geometry.loop_source,
        muted: item.geometry.muted,
        gain: item.geometry.item_gain,
    }
}

#[cfg(test)]
mod tests;
