//! Render cache settings and admission-policy migration.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/render_cache.md

use crate::config::defaults::default_true;

/// Render cache settings (persisted to app_config.json): whole-clip synthesis results stored
/// by content hash; capacity and age are clamped by `normalized()`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RenderCacheSettings {
    /// Master switch: render results are written to disk and reused on reopen (off = old
    /// behaviour).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Disk usage limit (MB; 0 = unlimited); beyond it the oldest entries are reclaimed down to
    /// 90%.
    #[serde(default = "default_render_cache_max_size_mb")]
    pub max_size_mb: u32,
    /// Entries not written for N days are cleaned up (0 = no age limit).
    #[serde(default = "default_render_cache_max_age_days")]
    pub max_age_days: u32,
    /// Clips shorter than this are not persisted (seconds; **0 = no lower bound, factory
    /// default**); the real guard is [`Self::min_entry_kb`] (see the docs page).
    #[serde(default = "default_render_cache_min_clip_secs")]
    pub min_clip_secs: f64,
    /// Entries smaller than this are not persisted (KB; 0 = unlimited, factory 4 KB, about
    /// 10 ms of 48 kHz stereo f32): only blocks empty / single-frame degenerate entries.
    #[serde(default = "default_render_cache_min_entry_kb")]
    pub min_entry_kb: u32,
    #[serde(default = "default_render_cache_max_entry_mb")]
    pub max_entry_mb: u32,
    /// Write mode: `"immediate"` (async write right after rendering) / `"onExit"` (batch on
    /// exit) / `"manual"` (only when the project is saved).
    #[serde(default = "default_render_cache_write_mode")]
    pub write_mode: String,
    /// Cache location: `"system"` (app cache directory, default) / `"custom"`.
    #[serde(default = "default_render_cache_location")]
    pub location: String,
    /// Custom cache directory (with `location = "custom"`; falls back to the system directory
    /// when not writable).
    #[serde(default)]
    pub custom_dir: Option<String>,
    /// Verify payload integrity on read (default on; off saves very little CPU, not advised).
    #[serde(default = "default_true")]
    pub verify_checksum: bool,
    /// Pause writing when free disk space drops below this (MB; 0 = no check).
    #[serde(default = "default_render_cache_min_free_disk_mb")]
    pub min_free_disk_mb: u32,
    #[serde(default = "default_true")]
    pub show_hit_stats: bool,
    /// Reuse the render cache when exporting audio (default on); off = export always renders
    /// by itself.
    #[serde(default = "default_true")]
    pub export_reuse_enabled: bool,
    /// Admission policy version (migration marker, not user-facing); see
    /// [`crate::config::AppConfig::migrated`] and the docs page.
    #[serde(default)]
    pub policy_version: u32,
}

pub const RENDER_CACHE_POLICY_VERSION: u32 = 2;

const LEGACY_DEFAULT_MIN_CLIP_SECS: f64 = 0.5;

fn default_render_cache_max_size_mb() -> u32 {
    4096
}
fn default_render_cache_max_age_days() -> u32 {
    90
}
fn default_render_cache_min_clip_secs() -> f64 {
    // 0 = no duration lower bound (see `RenderCacheSettings::min_clip_secs`).
    0.0
}
fn default_render_cache_min_entry_kb() -> u32 {
    4
}
fn default_render_cache_max_entry_mb() -> u32 {
    512
}
fn default_render_cache_write_mode() -> String {
    // Factory default: write only when the project is saved (`manual`). The frontend
    // `DEFAULT_RENDER_CACHE_SETTINGS` MUST stay consistent with this function.
    "manual".to_string()
}
fn default_render_cache_location() -> String {
    "system".to_string()
}
fn default_render_cache_min_free_disk_mb() -> u32 {
    512
}

impl Default for RenderCacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_size_mb: default_render_cache_max_size_mb(),
            max_age_days: default_render_cache_max_age_days(),
            min_clip_secs: default_render_cache_min_clip_secs(),
            min_entry_kb: default_render_cache_min_entry_kb(),
            max_entry_mb: default_render_cache_max_entry_mb(),
            write_mode: default_render_cache_write_mode(),
            location: default_render_cache_location(),
            custom_dir: None,
            verify_checksum: true,
            min_free_disk_mb: default_render_cache_min_free_disk_mb(),
            show_hit_stats: true,
            export_reuse_enabled: true,
            policy_version: RENDER_CACHE_POLICY_VERSION,
        }
    }
}

impl RenderCacheSettings {
    /// Normalizes: clamps numbers and validates enum strings (invalid values fall back to the
    /// default).
    pub fn normalized(&self) -> Self {
        let mut s = self.clone();
        s.max_size_mb = s.max_size_mb.min(1024 * 1024); // ≤ 1 TB
        s.max_age_days = s.max_age_days.min(3650);
        if !s.min_clip_secs.is_finite() {
            s.min_clip_secs = default_render_cache_min_clip_secs();
        }
        s.min_clip_secs = s.min_clip_secs.clamp(0.0, 60.0);
        s.min_entry_kb = s.min_entry_kb.min(64 * 1024); // ≤ 64 MB
        s.max_entry_mb = s.max_entry_mb.min(64 * 1024); // ≤ 64 GB
        s.min_free_disk_mb = s.min_free_disk_mb.min(1024 * 1024);
        if !matches!(s.write_mode.as_str(), "immediate" | "onExit" | "manual") {
            s.write_mode = default_render_cache_write_mode();
        }
        if !matches!(s.location.as_str(), "system" | "custom") {
            s.location = default_render_cache_location();
        }
        s.custom_dir = s
            .custom_dir
            .as_ref()
            .map(|dir| dir.trim().to_string())
            .filter(|dir| !dir.is_empty());
        s
    }

    /// Size limit (bytes; 0 = unlimited).
    pub fn max_size_bytes(&self) -> u64 {
        (self.max_size_mb as u64) * 1024 * 1024
    }

    /// Age threshold (seconds; 0 = unlimited).
    pub fn max_age_secs(&self) -> u64 {
        (self.max_age_days as u64) * 86_400
    }

    /// Per-entry upper limit (bytes; 0 = unlimited).
    pub fn max_entry_bytes(&self) -> u64 {
        (self.max_entry_mb as u64) * 1024 * 1024
    }

    /// Per-entry lower limit (bytes; 0 = unlimited).
    pub fn min_entry_bytes(&self) -> u64 {
        (self.min_entry_kb as u64) * 1024
    }

    /// Disk space to keep free (bytes; 0 = no check).
    pub fn min_free_disk_bytes(&self) -> u64 {
        (self.min_free_disk_mb as u64) * 1024 * 1024
    }

    /// Admission policy migration (idempotent; only at the config read boundary, see
    /// `AppConfig::migrated`); must not go into `normalized()`.
    pub fn migrate_admission_policy(&mut self) {
        if self.policy_version >= RENDER_CACHE_POLICY_VERSION {
            return;
        }
        // Only the old factory duration bound is handled; the byte bound needs no migration
        // (serde fills the factory value, and resetting on 0 would overwrite an explicit 0).
        if (self.min_clip_secs - LEGACY_DEFAULT_MIN_CLIP_SECS).abs() < f64::EPSILON {
            self.min_clip_secs = default_render_cache_min_clip_secs();
        }
        self.policy_version = RENDER_CACHE_POLICY_VERSION;
    }
}

#[cfg(test)]
mod tests;
