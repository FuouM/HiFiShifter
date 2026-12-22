//! Auto backup settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/auto_backup.md

use crate::config::defaults::default_true;

/// Auto backup settings (persisted to app_config.json): `save_on_save_enabled` rotates the
/// target into a backup copy before a manual save; `timed_backup_*` configure timed backup
/// (interval in seconds, path template with placeholders and time formats).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AutoBackupSettings {
    #[serde(default = "default_true")]
    pub save_on_save_enabled: bool,
    #[serde(default)]
    pub timed_backup_enabled: bool,
    #[serde(default = "default_timed_backup_interval_sec")]
    pub timed_backup_interval_sec: u32,
    #[serde(default = "default_timed_backup_path_template")]
    pub timed_backup_path_template: String,
}

fn default_timed_backup_interval_sec() -> u32 {
    300
}

fn default_timed_backup_path_template() -> String {
    "<ProjectFolder>/HiFiShifter Backup/<ProjectName>_%Y-%m-%d-%H-%M-%S.hshp".to_string()
}

impl Default for AutoBackupSettings {
    fn default() -> Self {
        Self {
            save_on_save_enabled: true,
            timed_backup_enabled: false,
            timed_backup_interval_sec: default_timed_backup_interval_sec(),
            timed_backup_path_template: default_timed_backup_path_template(),
        }
    }
}

impl AutoBackupSettings {
    pub fn normalized(&self) -> Self {
        let interval = self.timed_backup_interval_sec.clamp(1, 86_400);
        let template = {
            let trimmed = self.timed_backup_path_template.trim();
            if trimmed.is_empty() {
                default_timed_backup_path_template()
            } else {
                trimmed.to_string()
            }
        };

        Self {
            save_on_save_enabled: self.save_on_save_enabled,
            timed_backup_enabled: self.timed_backup_enabled,
            timed_backup_interval_sec: interval,
            timed_backup_path_template: template,
        }
    }
}
