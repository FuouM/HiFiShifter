# config/settings/auto_backup.rs

Source: `backend/hifishifter-kernel/src/config/settings/auto_backup.rs`

## `AutoBackupSettings`

- `save_on_save_enabled`: on manual save / save as, rotate the target file into a backup copy
  before saving.
- `timed_backup_enabled`: whether timed backup is enabled.
- `timed_backup_interval_sec`: timed backup check interval (seconds).
- `timed_backup_path_template`: backup target path template with placeholders and time
  formats.
