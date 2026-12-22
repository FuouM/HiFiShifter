//! Editing-backend abstraction: which host this is and what it can do, shared by app and plugin.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/host.md

use serde::Serialize;

/// Identity of the current editing backend. See the design notes for why identity is explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    /// REAPER native VST3/ARA extension: has item GUIDs, can write clip geometry back.
    Reaper,
    /// Generic ARA 2.0 host: can see, hear, render and tune; clip geometry is read-only.
    AraOnly,
    /// Host offers neither the native extension nor an ARA binding for this instance.
    /// Audio arrives through the VST3 input bus (Capture path); see the design notes.
    Capture,
}

impl HostKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            HostKind::Reaper => "reaper",
            HostKind::AraOnly => "ara_only",
            HostKind::Capture => "capture",
        }
    }

    /// Whether clip geometry may be written back to the host. Implied by identity, not by a
    /// capability bit (ARA-only and Capture never write).
    pub const fn clip_write_allowed(self) -> bool {
        matches!(self, HostKind::Reaper)
    }
}

/// How far the VocalShifter file clipboard works on this backend (three states, not a bool;
/// see the design notes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VsClipboardCapability {
    /// No VocalShifter on this host/platform (non-Windows).
    #[default]
    None,
    /// Clipboard parameter lines go into the plugin's own curves; project/track content is
    /// rejected.
    ParamsOnly,
    /// Parameter lines and projects (track creation + media import) are both supported.
    Full,
}

impl VsClipboardCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            VsClipboardCapability::None => "none",
            VsClipboardCapability::ParamsOnly => "params-only",
            VsClipboardCapability::Full => "full",
        }
    }

    /// Plugin-backend capability on this platform: VocalShifter exists only on Windows.
    pub const fn plugin_platform_default() -> Self {
        if cfg!(windows) {
            VsClipboardCapability::ParamsOnly
        } else {
            VsClipboardCapability::None
        }
    }
}

/// What a backend can do. Each field is one independent user-visible operation family.
/// Fixed fields (not a map) make a backend that forgets a capability fail to compile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilities {
    /// Host provides live playback position / state.
    pub transport: bool,
    /// Host provides clip geometry (position / length / source window / rate).
    pub clip_geometry: bool,
    /// Host allows writing clip geometry back.
    pub clip_write: bool,
    pub split: bool,
    /// Undo history lives on the host's authoritative stack (`false` = plugin-owned local stack).
    pub undo_stack: bool,
    /// Host allows importing audio (creates track and item).
    pub media_import: bool,
    pub track_create: bool,
    /// Host provides a full item clipboard.
    pub item_clipboard: bool,
    /// Host provides fade-shape axes (the "is it present" layer beside the `fade_axes_v2` bool).
    pub fade_axes: bool,
    /// Plugin can export processed audio to a file. Needs no host write API (true on ARA-only).
    pub export_audio: bool,
    /// Plugin can export plain data files (layout / theme / vibrato presets). Separate from
    /// `export_audio` because the failure surfaces differ.
    pub export_data: bool,
    /// Host allows reading/writing item gain (REAPER item D_VOL).
    pub clip_item_gain: bool,
    /// Host allows reading/writing take gain (REAPER take D_VOL, including polarity).
    pub clip_take_gain: bool,
    /// Host allows reading/writing track gain (track D_VOL).
    pub track_volume: bool,
    /// Host allows writing back the take's playback direction (reverse). Independent of
    /// `clip_write`: it needs `Get/SetItemStateChunk`.
    pub clip_reverse: bool,
    /// Host allows reading/writing the take pitch envelope (REAPER PITCHENV) and `D_PITCH`.
    /// One bit because the API bundle is all-or-nothing.
    pub take_pitch_bridge: bool,
    /// Host allows enumerating/reading MIDI takes on items.
    pub midi_read: bool,
    pub midi_create: bool,
    /// Host allows writing back existing MIDI takes.
    pub midi_write: bool,
    /// Host allows baking a pitch source into a standalone MIDI item (needs create + write).
    pub midi_bake: bool,
    /// Host allows splitting by source MIDI file track (needs create + re-readable source_path).
    pub midi_split_tracks: bool,
    /// Backend obtains audio from the VST3 input bus (Capture path). Currently usable, unlike
    /// the `HostKind::Capture` identity; may be `false` on Capture when the host gives no
    /// `ProcessContext`.
    pub capture: bool,
    /// Three-state VocalShifter file clipboard capability (see [`VsClipboardCapability`]).
    pub vs_clipboard: VsClipboardCapability,
}

impl HostCapabilities {
    /// Supports nothing: used while no backend is bound.
    pub const fn none() -> Self {
        Self {
            transport: false,
            clip_geometry: false,
            clip_write: false,
            split: false,
            undo_stack: false,
            media_import: false,
            track_create: false,
            item_clipboard: false,
            fade_axes: false,
            export_audio: false,
            export_data: false,
            clip_item_gain: false,
            clip_take_gain: false,
            track_volume: false,
            clip_reverse: false,
            take_pitch_bridge: false,
            midi_read: false,
            midi_create: false,
            midi_write: false,
            midi_bake: false,
            midi_split_tracks: false,
            capture: false,
            vs_clipboard: VsClipboardCapability::None,
        }
    }

    /// ARA-only backend: see, hear, render, tune and export; clip geometry is read-only.
    pub const fn ara_only() -> Self {
        Self {
            transport: true,
            clip_geometry: true,
            clip_write: false,
            split: false,
            undo_stack: false,
            media_import: false,
            track_create: false,
            item_clipboard: false,
            fade_axes: false,
            export_audio: true,
            export_data: true,
            clip_item_gain: false,
            clip_take_gain: false,
            track_volume: false,
            clip_reverse: false,
            take_pitch_bridge: false,
            midi_read: false,
            midi_create: false,
            midi_write: false,
            midi_bake: false,
            midi_split_tracks: false,
            capture: false,
            vs_clipboard: VsClipboardCapability::plugin_platform_default(),
        }
    }

    /// Capture backend (no native extension, no ARA binding): records and exports, but owns
    /// no host clip geometry.
    pub const fn capture_backend() -> Self {
        Self {
            transport: true,
            clip_geometry: false,
            clip_write: false,
            split: false,
            undo_stack: false,
            media_import: false,
            track_create: false,
            item_clipboard: false,
            fade_axes: false,
            export_audio: true,
            export_data: true,
            // The Capture timeline is plugin-owned: all three gain layers apply here.
            clip_item_gain: true,
            clip_take_gain: true,
            track_volume: true,
            clip_reverse: false,
            take_pitch_bridge: false,
            midi_read: false,
            midi_create: false,
            midi_write: false,
            midi_bake: false,
            midi_split_tracks: false,
            capture: true,
            vs_clipboard: VsClipboardCapability::plugin_platform_default(),
        }
    }
}

/// An editing backend: reports identity and capabilities, plus host name / version for
/// diagnostics.
pub trait EditorHost: Send + Sync {
    fn kind(&self) -> HostKind;

    fn capabilities(&self) -> HostCapabilities;

    /// Host application name (diagnostics only; never branch on it).
    fn app_name(&self) -> Option<&str> {
        None
    }

    /// Raw host version string (diagnostics only).
    fn app_version(&self) -> Option<&str> {
        None
    }
}

#[cfg(test)]
mod tests;
