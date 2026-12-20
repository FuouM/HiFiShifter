//! Caller-supplied clip policy: the settings the clip commands used to read from process globals.

/// Settings that shape clip creation and edits. Callers build it from
/// `crate::config::clip_policy()`; `state` never reads process-wide config itself.
///
/// `Default` equals the process defaults of the two settings (both on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipPolicy {
    /// New audio blocks start with looping enabled ("loop new audio blocks").
    pub loop_new_clips: bool,
    /// Content-level edits go to every take of a clip ("sync edit all takes").
    pub sync_edits_across_takes: bool,
}

impl Default for ClipPolicy {
    fn default() -> Self {
        Self {
            loop_new_clips: true,
            sync_edits_across_takes: true,
        }
    }
}
