//! The single resolver from REAPER take geometry to the kernel Clip source window.
//!
//! Design notes: docs/backend/hifishifter-kernel/take_geometry.md

/// REAPER `SOURCE SECTION` `MODE` bit: section bounds invalid (whole media); see the docs page.
pub const SECTION_MODE_WHOLE_SOURCE: i32 = 1;
/// REAPER `SOURCE SECTION` `MODE` bit: reverse playback. The host's own "Toggle take reverse"
/// writes `MODE 3` (= `WHOLE_SOURCE | REVERSED`) + a mirrored `SOFFS`.
pub const SECTION_MODE_REVERSED: i32 = 2;

pub fn section_mode_reversed(mode: i32) -> bool {
    mode & SECTION_MODE_REVERSED != 0
}

pub fn section_mode_whole_source(mode: i32) -> bool {
    mode & SECTION_MODE_WHOLE_SOURCE != 0
}

/// `SOURCE SECTION` from `.rpp` text -> addressable section. Returns `None` when `MODE` has the
/// whole-media bit (the host ignores `STARTPOS`/`LENGTH`; using them would shrink the mirror
/// axis). `MODE 0/2` keep their bounds.
pub fn section_from_rpp(
    mode: i32,
    start_sec: f64,
    length_sec: Option<f64>,
) -> Option<SourceSection> {
    if section_mode_whole_source(mode) {
        return None;
    }
    Some(SourceSection {
        start_sec,
        length_sec,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceSection {
    pub start_sec: f64,
    /// Section length (seconds); None or non-positive means "to the end of the media".
    pub length_sec: Option<f64>,
}

/// Consumption window in the kernel's forward domain (always start <= end). A newtype so the
/// mirrored host value cannot be mistaken for it (see the docs page).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForwardWindow {
    start: f64,
    end: f64,
}

impl ForwardWindow {
    /// A window needs finite values and start <= end; otherwise `None` (callers treat it as
    /// "no content").
    pub fn new(start: f64, end: f64) -> Option<Self> {
        (start.is_finite() && end.is_finite() && start <= end).then_some(Self { start, end })
    }
    pub fn start(self) -> f64 {
        self.start
    }
    pub fn end(self) -> f64 {
        self.end
    }
    pub fn span(self) -> f64 {
        self.end - self.start
    }
}

/// Start offset in the host's mirrored domain (D_STARTOFFS). A newtype so mirrored handling is
/// visible in signatures; it only appears when writing to the host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MirroredOffset(f64);

impl MirroredOffset {
    pub fn value(self) -> f64 {
        self.0
    }
}

/// Geometry input of one take (host independent): plain data, since both host types (RPP
/// `ReaperTake` and the plugin's live getters) reduce to these f64 values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TakeGeometry {
    /// SOFFS / D_STARTOFFS. A mirrored quantity for reversed takes (see the docs page).
    pub start_offset_sec: f64,
    pub item_length_sec: f64,
    /// Playback rate (PLAYRATE[0] / D_PLAYRATE), sign preserved: a negative rate is one of the
    /// two sources of reverse (taking `.abs()` would render such takes forward).
    pub play_rate_signed: f64,
    /// Total media duration (seconds); None = unknown (missing media / not decoded yet).
    pub media_duration_sec: Option<f64>,
    /// SECTION bounds (RPP STARTPOS/LENGTH, or live PCM_Source_GetSectionInfo).
    pub section: Option<SourceSection>,
    /// Direction: `play_rate < 0` or the SECTION `MODE` reverse bit (app), or the host direction
    /// bit (plugin). Three-state: `None` = unreadable, which makes
    /// [`TakeGeometry::forward_source_window`] return `None` (callers keep the host mirrored
    /// coordinates and log a reading); never silently render forward.
    pub reversed: Option<bool>,
    pub loop_enabled: bool,
}

impl TakeGeometry {
    /// App-side direction: negative rate or the reverse bit. Both sources are needed (REAPER has
    /// two ways to express reverse), and the bit is tested instead of `MODE > 0` because
    /// `MODE 1` is a forward whole-media section.
    pub fn reversed_from_host(play_rate_signed: f64, section_mode: i32) -> bool {
        play_rate_signed < 0.0 || section_mode_reversed(section_mode)
    }

    /// Rate magnitude, floored at 0.01 (same as the app's raw_play_rate.abs().max(0.01)).
    pub fn play_rate_magnitude(&self) -> f64 {
        if self.play_rate_signed.is_finite() {
            self.play_rate_signed.abs().max(0.01)
        } else {
            1.0
        }
    }

    /// Seconds this take consumes in the source domain: item length x |rate|.
    pub fn consumed_sec(&self) -> f64 {
        (self.item_length_sec.max(0.0)) * self.play_rate_magnitude()
    }

    /// Addressable source range (min_bound, max_bound) and whether a SECTION exists.
    fn source_bounds(&self) -> (f64, f64, bool) {
        let min_bound = self
            .section
            .map(|section| section.start_sec.max(0.0))
            .unwrap_or(0.0);
        let max_bound =
            take_axis_sec(self.section, self.media_duration_sec, None).unwrap_or(f64::INFINITY);
        (min_bound, max_bound, self.section.is_some())
    }

    pub fn direction_known(&self) -> bool {
        self.reversed.is_some()
    }

    /// Effective direction (`None` counts as forward in the math; callers must ask
    /// `direction_known` first).
    pub fn is_reversed(&self) -> bool {
        self.reversed.unwrap_or(false)
    }

    /// Mirror axis; `None` when reversed and the axis is unknown (see [`take_axis_sec`]).
    pub fn axis_sec(&self) -> Option<f64> {
        let (_, max_bound, _) = self.source_bounds();
        max_bound.is_finite().then_some(max_bound)
    }

    /// Entry anchor (source seconds): window start when forward, window end when reversed.
    /// `None` when the axis is unknown: never fall back to the raw reading (see the docs page).
    fn source_anchor(&self, min_bound: f64, max_bound: f64, has_section: bool) -> Option<f64> {
        let reversed = self.reversed?;
        let section_start = self.section.map(|section| section.start_sec).unwrap_or(0.0);
        // Negative SOFFS is legal only for forward + no SECTION (REAPER left-extended item,
        // leading silence); otherwise treated as 0, like the app.
        let soffs_nonneg = self.start_offset_sec.max(0.0);

        let primary = if has_section {
            if reversed {
                max_bound - soffs_nonneg
            } else {
                section_start + soffs_nonneg
            }
        } else if reversed {
            if !max_bound.is_finite() {
                return None;
            }
            max_bound - soffs_nonneg
        } else {
            // REAPER left-extended items (negative SOFFS = leading silence): keep the raw sign,
            // clamp the upper bound only when the media duration is known.
            self.start_offset_sec.clamp(-1_000_000.0, max_bound)
        };

        let mut anchor = if has_section || reversed {
            primary.clamp(min_bound, max_bound)
        } else if primary.is_finite() {
            primary
        } else {
            0.0
        };

        // This compatibility rule holds for forward takes only: for reverse takes SOFFS is a
        // mirrored quantity with a single correct interpretation (see the docs page).
        if has_section && !reversed {
            let alt = soffs_nonneg.clamp(min_bound, max_bound);
            let primary_span = max_bound - anchor;
            let alt_span = max_bound - alt;
            if alt_span > primary_span {
                anchor = alt;
            }
        }
        Some(anchor)
    }

    /// The forward source window this take consumes (start <= end). This is the only window
    /// handed to the kernel (which uses its end when reversed: do not flip again). `None` for
    /// unreadable direction, reversed without axis, or degenerate geometry; callers then keep
    /// the host mirrored coordinates and log a reading instead of rendering.
    pub fn forward_source_window(&self) -> Option<ForwardWindow> {
        let (min_bound, max_bound, has_section) = self.source_bounds();
        let consumed = self.consumed_sec();
        let reversed = self.reversed?;
        let anchor = self.source_anchor(min_bound, max_bound, has_section)?;

        let (start, end) = if self.loop_enabled {
            // Loop: the window is the full anchor -> usable bound range, not clamped by item
            // length; the engine wraps playback beyond it with the window period.
            if reversed {
                (min_bound.min(anchor), anchor)
            } else {
                let end = if max_bound.is_finite() {
                    max_bound.max(anchor)
                } else {
                    // Unknown media duration: fall back to the consumed amount (no wrap material).
                    anchor + consumed
                };
                (anchor, end)
            }
        } else if reversed {
            let end = anchor;
            ((end - consumed).max(min_bound).min(end), end)
        } else {
            // Non-loop forward: end = start + consumed, not clamped by media duration (REAPER
            // renders the excess of an over-long item as a silent tail; import must keep it).
            (anchor, anchor + consumed)
        };
        ForwardWindow::new(start, end)
    }

    pub fn forward_window_end_sec(&self) -> Option<f64> {
        self.forward_source_window().map(ForwardWindow::end)
    }

    /// Wrap period of a loop source (source seconds): the section length with a SECTION, else
    /// the media length. `None` = unknown; callers keep the historical behavior and log a
    /// reading ("unknown" is not "no loop"). See the docs page.
    pub fn loop_period_sec(&self) -> Option<f64> {
        if let Some(length) = self
            .section
            .and_then(|section| section.length_sec)
            .filter(|length| length.is_finite() && *length > 1e-9)
        {
            return Some(length);
        }
        self.media_duration_sec
            .filter(|duration| duration.is_finite() && *duration > 1e-9)
    }
}

/// Mirror axis (seconds) of a reversed take: the single source for both read and write sides.
/// Takes `min(1, 2|3)` of the SECTION end, ARA source duration and decoded duration; none
/// available => `None` (never guess). It deliberately does not take `soffs` (see the docs page).
pub fn take_axis_sec(
    section: Option<SourceSection>,
    ara_duration: Option<f64>,
    decoded_duration: Option<f64>,
) -> Option<f64> {
    let mut axis = f64::INFINITY;
    if let Some(section) = section {
        let start = section.start_sec.max(0.0);
        if let Some(length) = section
            .length_sec
            .filter(|len| len.is_finite() && *len > 0.0)
        {
            axis = axis.min((start + length).max(start));
        }
    }
    // ARA duration takes priority over decoded duration: it is the value shared with the host,
    // so write-back round-trips bit-exactly.
    for candidate in [ara_duration, decoded_duration].into_iter().flatten() {
        if candidate.is_finite() && candidate > 0.0 {
            axis = axis.min(candidate);
            break;
        }
    }
    axis.is_finite().then_some(axis)
}

/// Residual of read -> write -> read: the forward window folded back to a host reading by
/// `axis`, minus the host's original `soffs`. A runtime invariant (see the docs page).
pub fn roundtrip_residual(
    forward: ForwardWindow,
    axis_sec: Option<f64>,
    host_offset_sec: f64,
) -> Option<f64> {
    let axis = axis_sec.filter(|value| value.is_finite() && *value > 0.0)?;
    if !host_offset_sec.is_finite() {
        return None;
    }
    Some((axis - forward.end()) - host_offset_sec)
}

/// Cuts the parent's forward window into a child window by the child's playback-time offset /
/// length (`offset_sec` from the left segment start, `length_sec` its playback length).
/// Direction decides the consumption axis: +rate forward, -rate reversed. The parent window is
/// what was audible before the split, so the child must partition it (same formula as
/// `state::model::split_clip_take_window`); host readings only validate.
pub fn split_child_window(
    left: ForwardWindow,
    rate: f64,
    offset_sec: f64,
    length_sec: f64,
    reversed: bool,
) -> Option<ForwardWindow> {
    let rate = if rate.is_finite() && rate > 1e-6 {
        rate
    } else {
        1.0
    };
    let offset = if offset_sec.is_finite() {
        offset_sec.max(0.0)
    } else {
        0.0
    };
    let length = if length_sec.is_finite() {
        length_sec.max(0.0)
    } else {
        0.0
    };
    if reversed {
        let end = left.end() - offset * rate;
        ForwardWindow::new(end - length * rate, end)
    } else {
        let start = left.start() + offset * rate;
        ForwardWindow::new(start, start + length * rate)
    }
}

/// Forward window end -> host SOFFS (mirrored domain); the inverse of
/// [TakeGeometry::forward_source_window]. `axis_sec` is the mirror axis (same source as the read
/// side: min(section end, media length)). `None` when the axis is unavailable: better not to
/// write than to write a wrong start.
pub fn host_start_offset(forward: ForwardWindow, axis_sec: Option<f64>) -> Option<MirroredOffset> {
    let axis = axis_sec.filter(|value| value.is_finite() && *value > 0.0)?;
    if !forward.end().is_finite() {
        return None;
    }
    Some(MirroredOffset(axis - forward.end()))
}

#[cfg(test)]
mod tests;
