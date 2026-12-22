//! Process-wide effective values synchronized from the UI settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/process_policy.md

use super::settings::ChannelImportPolicy;
use crate::sync::{MutexExt, RwLockExt};

/// Process-wide effective value of "enable looping for new audio blocks" (default true),
/// synchronized on load/save of the settings; read by creation points without `AppState`.
pub static LOOP_NEW_CLIPS_DEFAULT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn loop_new_clips_default() -> bool {
    LOOP_NEW_CLIPS_DEFAULT.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_loop_new_clips_default(enabled: bool) {
    LOOP_NEW_CLIPS_DEFAULT.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

pub static SYNC_EDITS_ACROSS_TAKES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn sync_edits_across_takes() -> bool {
    SYNC_EDITS_ACROSS_TAKES.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_sync_edits_across_takes(enabled: bool) {
    SYNC_EDITS_ACROSS_TAKES.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Snapshot of the clip settings above, passed to the `TimelineState` clip commands.
pub fn clip_policy() -> crate::state::ClipPolicy {
    crate::state::ClipPolicy {
        loop_new_clips: loop_new_clips_default(),
        sync_edits_across_takes: sync_edits_across_takes(),
    }
}

/// Process-wide value of "auto write take pitch" (default off), synchronized by
/// `ui_settings_apply::apply`; read by the 100 ms session heartbeat.
pub static REAPER_AUTO_TAKE_PITCH_WRITE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn reaper_auto_take_pitch_write() -> bool {
    REAPER_AUTO_TAKE_PITCH_WRITE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_reaper_auto_take_pitch_write(enabled: bool) {
    REAPER_AUTO_TAKE_PITCH_WRITE.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Process-wide effective value of the import channel policy (default "smart conversion"),
/// synchronized by `commands::ui_settings` on load/save, like `LOOP_NEW_CLIPS_DEFAULT`.
static CHANNEL_IMPORT_POLICY: std::sync::OnceLock<std::sync::RwLock<ChannelImportPolicy>> =
    std::sync::OnceLock::new();

fn channel_import_policy_cell() -> &'static std::sync::RwLock<ChannelImportPolicy> {
    CHANNEL_IMPORT_POLICY.get_or_init(|| std::sync::RwLock::new(ChannelImportPolicy::default()))
}

pub fn channel_import_policy() -> ChannelImportPolicy {
    channel_import_policy_cell().read_or_recover().clone()
}

pub fn set_channel_import_policy(policy: &ChannelImportPolicy) {
    let normalized = policy.normalized();
    *channel_import_policy_cell().write_or_recover() = normalized;
}

/// Process-wide unvoiced-frame fill policy (default `bridge`), delivered by
/// `ui_settings_apply::apply` and read at the export boundary.
static UNVOICED_PITCH_POLICY: std::sync::OnceLock<
    std::sync::RwLock<crate::pitch_bridge::UnvoicedFill>,
> = std::sync::OnceLock::new();

fn unvoiced_pitch_policy_cell() -> &'static std::sync::RwLock<crate::pitch_bridge::UnvoicedFill> {
    UNVOICED_PITCH_POLICY
        .get_or_init(|| std::sync::RwLock::new(crate::pitch_bridge::UnvoicedFill::default()))
}

pub fn unvoiced_pitch_policy() -> crate::pitch_bridge::UnvoicedFill {
    *unvoiced_pitch_policy_cell().read_or_recover()
}

/// Synchronizes the process-wide unvoiced-frame fill policy (**lenient parsing**, invalid
/// values fall back to the default).
pub fn set_unvoiced_pitch_policy(value: &str) {
    *unvoiced_pitch_policy_cell().write_or_recover() =
        crate::pitch_bridge::UnvoicedFill::from_name(value);
}

/// Test-only: serializes every test that rewrites **process-wide settings**; take this lock
/// before touching those globals. Deliberately not `#[cfg(test)]` (see the docs page).
pub fn channel_policy_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock_or_recover()
}

#[cfg(test)]
mod tests;
