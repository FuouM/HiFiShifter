//! Channel import policy and tolerance migration.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/channel_import.md

/// Channel handling policy at media import (`ui.channelImportPolicy`). Applies only to new
/// takes without channel authority; REAPER import/export carries `CHANMODE` and never uses it
/// (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ChannelImportPolicy {
    /// Overall policy: `"smart"` (default) / `"alwaysMono"` / `"off"`.
    #[serde(default = "default_channel_import_mode")]
    pub mode: String,
    #[serde(default = "default_detect_window_sec")]
    pub window_sec: f64,
    /// Number of sampling windows (0 = unlimited, scan the whole consumed region).
    #[serde(default = "default_detect_window_count")]
    pub window_count: usize,
    /// Per-sample absolute difference tolerance, normalized `[0, 1]` (1 = full scale); default
    /// 1e-2 (1%, about -40 dBFS), rationale in the docs page.
    #[serde(default = "default_detect_tolerance")]
    pub tolerance: f32,
    /// Conversion target mode: 2 = mix to mono (default) / 3 = left only / 4 = right only.
    #[serde(default = "default_mono_target_mode")]
    pub mono_target_mode: i32,
    /// Migration marker of the tolerance default (not user-facing; see the docs page).
    #[serde(default)]
    pub tolerance_version: u32,
}

pub const CHANNEL_TOLERANCE_VERSION: u32 = 1;

pub const LEGACY_DEFAULT_TOLERANCE: f32 = 1e-3;

fn default_channel_import_mode() -> String {
    "smart".to_string()
}
fn default_detect_window_sec() -> f64 {
    0.25
}
fn default_detect_window_count() -> usize {
    12
}
fn default_detect_tolerance() -> f32 {
    // Single source of truth: the detection module defines the default tolerance.
    crate::stereo_detect::DEFAULT_TOLERANCE
}
fn default_mono_target_mode() -> i32 {
    2
}

impl Default for ChannelImportPolicy {
    fn default() -> Self {
        Self {
            mode: default_channel_import_mode(),
            window_sec: default_detect_window_sec(),
            window_count: default_detect_window_count(),
            tolerance: default_detect_tolerance(),
            mono_target_mode: default_mono_target_mode(),
            tolerance_version: CHANNEL_TOLERANCE_VERSION,
        }
    }
}

impl ChannelImportPolicy {
    pub fn normalized(&self) -> Self {
        let mode = match self.mode.as_str() {
            "smart" | "alwaysMono" | "off" => self.mode.clone(),
            _ => default_channel_import_mode(),
        };
        let window_sec = if self.window_sec.is_finite() {
            self.window_sec.clamp(0.05, 5.0)
        } else {
            default_detect_window_sec()
        };
        let tolerance = if self.tolerance.is_finite() {
            // Tolerance is relative to full scale = 1; the upper bound of 100% (any difference
            // counts as fake stereo) is left to the user.
            self.tolerance.clamp(0.0, 1.0)
        } else {
            default_detect_tolerance()
        };
        let mono_target_mode = match self.mono_target_mode {
            2..=4 => self.mono_target_mode,
            _ => default_mono_target_mode(),
        };

        Self {
            mode,
            window_sec,
            window_count: self.window_count.min(256),
            tolerance,
            mono_target_mode,
            // The migration marker is not "value clamping": pass it through unchanged, or the
            // migration would re-decide on every read/write.
            tolerance_version: self.tolerance_version,
        }
    }

    /// Tolerance default migration (idempotent; only at the config read boundary, see
    /// `AppConfig::migrated`); must not go into `normalized()`.
    pub fn migrate_tolerance(&mut self) {
        if self.tolerance_version >= CHANNEL_TOLERANCE_VERSION {
            return;
        }
        if (self.tolerance - LEGACY_DEFAULT_TOLERANCE).abs() < f32::EPSILON {
            self.tolerance = default_detect_tolerance();
        }
        self.tolerance_version = CHANNEL_TOLERANCE_VERSION;
    }

    pub fn is_smart(&self) -> bool {
        self.mode == "smart"
    }

    pub fn is_off(&self) -> bool {
        self.mode == "off"
    }

    /// Detection parameters for the explicit scan command: always detection semantics, reusing
    /// only the tuned window / tolerance / target mode (see the docs page).
    pub fn for_explicit_scan(&self) -> Self {
        Self {
            mode: "smart".to_string(),
            ..self.normalized()
        }
    }

    /// Parameters for the detection module, with the background-scan container budget
    /// ([`crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC`]); import paths narrow it.
    pub fn detect_options(&self) -> crate::stereo_detect::DetectOptions {
        let n = self.normalized();
        crate::stereo_detect::DetectOptions {
            window_sec: n.window_sec,
            window_count: n.window_count,
            tolerance: n.tolerance,
            container_budget_sec: crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC,
        }
        .normalized()
    }
}

#[cfg(test)]
mod tests;
