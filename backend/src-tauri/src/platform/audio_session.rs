//! Audio session: system-level audio lifecycle on mobile (no-op on desktop).
//!
//! Design notes: docs/backend/src-tauri/platform/audio_session.md

/// Purpose of the audio session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    /// Playback only: iOS should set `AVAudioSessionCategoryPlayback`.
    Playback,
    /// Playback + recording: iOS should set `AVAudioSessionCategoryPlayAndRecord` and handle
    /// route changes.
    PlayAndRecord,
}

/// Startup configuration.
pub fn configure(app: &tauri::AppHandle) {
    if !crate::platform::is_mobile() {
        return;
    }
    report_pending(app, Usage::Playback);
}

/// Switches to another usage (called when recording starts / ends).
pub fn set_usage(app: &tauri::AppHandle, usage: Usage) {
    if !crate::platform::is_mobile() {
        return;
    }
    report_pending(app, usage);
}

/// Logs that the native session is not wired yet (neither `todo!()` nor a silent no-op).
fn report_pending(app: &tauri::AppHandle, usage: Usage) {
    let os = crate::platform::os();
    log::warn!(
        "[audio_session] native audio session not configured yet on {os:?} (usage={usage:?}); \
         iOS defaults to .soloAmbient, so the silent switch and screen lock will mute playback."
    );
    // Must be visible in the diagnostic bundle: the only evidence that the category was never set.
    let _ = app;
}

/// Whether the system reports interruptions (incoming call / other apps) to us.
pub fn focus_events_available() -> bool {
    false
}
