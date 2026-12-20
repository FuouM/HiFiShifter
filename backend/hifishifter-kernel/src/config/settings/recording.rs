//! Recording settings.

/// Recording settings (persisted to app_config.json). `source_device`: `"default"` (system
/// input), `"input:<name>"` or `"loopback:<name>"` (system sound, WASAPI); `path_template`
/// supports `<ProjectFolder>`, `<ProjectName>` and strftime formats.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSettings {
    #[serde(default = "default_recording_source_device")]
    pub source_device: String,
    #[serde(default = "default_recording_capture_mode")]
    pub capture_mode: String,
    /// Output device used for system-sound capture: "default" or an endpoint
    /// id / legacy device name.
    #[serde(default = "default_recording_loopback_device")]
    pub loopback_device: String,
    #[serde(default)]
    pub capture_app_id: String,
    #[serde(default)]
    pub capture_app_name: String,
    /// Executable name of the selected application, used to re-match the app
    /// after it restarts with a new PID.
    #[serde(default)]
    pub capture_app_process: String,
    #[serde(default = "default_recording_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_recording_bit_depth")]
    pub bit_depth: u32,
    #[serde(default = "default_recording_channels")]
    pub channels: u16,
    #[serde(default = "default_recording_gain_db")]
    pub input_gain_db: f32,
    #[serde(default)]
    pub monitor_enabled: bool,
    #[serde(default = "default_recording_gain_db")]
    pub monitor_gain_db: f32,
    #[serde(default)]
    pub countdown_sec: u32,
    #[serde(default)]
    pub auto_normalize: bool,
    #[serde(default)]
    pub auto_stop_at_selection_end: bool,
    #[serde(default = "default_recording_path_template")]
    pub path_template: String,
}

fn default_recording_source_device() -> String {
    "default".to_string()
}

fn default_recording_capture_mode() -> String {
    "device".to_string()
}

fn default_recording_loopback_device() -> String {
    "default".to_string()
}

fn default_recording_sample_rate() -> u32 {
    48_000
}

fn default_recording_bit_depth() -> u32 {
    24
}

fn default_recording_channels() -> u16 {
    2
}

fn default_recording_gain_db() -> f32 {
    0.0
}

fn default_recording_path_template() -> String {
    "<ProjectFolder>/HiFiShifter Record/%Y-%m-%d-%H-%M-%S.wav".to_string()
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            source_device: default_recording_source_device(),
            capture_mode: default_recording_capture_mode(),
            loopback_device: default_recording_loopback_device(),
            capture_app_id: String::new(),
            capture_app_name: String::new(),
            capture_app_process: String::new(),
            sample_rate: default_recording_sample_rate(),
            bit_depth: default_recording_bit_depth(),
            channels: default_recording_channels(),
            input_gain_db: default_recording_gain_db(),
            monitor_enabled: false,
            monitor_gain_db: default_recording_gain_db(),
            countdown_sec: 0,
            auto_normalize: false,
            auto_stop_at_selection_end: false,
            path_template: default_recording_path_template(),
        }
    }
}

impl RecordingSettings {
    pub fn normalized(&self) -> Self {
        let source_device = {
            let trimmed = self.source_device.trim();
            if trimmed.is_empty() {
                default_recording_source_device()
            } else {
                trimmed.to_string()
            }
        };
        let capture_mode = {
            let trimmed = self.capture_mode.trim();
            match trimmed {
                "loopback" | "application" => trimmed.to_string(),
                // Migrate legacy `source_device = "loopback:<name>"` values
                // saved by older builds into the new capture mode.
                _ if source_device.starts_with("loopback:") => "loopback".to_string(),
                _ => default_recording_capture_mode(),
            }
        };
        let loopback_device = {
            let trimmed = self.loopback_device.trim();
            if trimmed.is_empty() {
                if let Some(name) = source_device.strip_prefix("loopback:") {
                    name.trim().to_string()
                } else {
                    default_recording_loopback_device()
                }
            } else {
                trimmed.to_string()
            }
        };
        let sample_rate = if (8_000..=192_000).contains(&self.sample_rate) {
            self.sample_rate
        } else {
            default_recording_sample_rate()
        };
        let bit_depth = match self.bit_depth {
            16 | 32 => self.bit_depth,
            _ => 24,
        };
        let channels = if self.channels == 1 { 1 } else { 2 };
        let input_gain_db = self.input_gain_db.clamp(-24.0, 24.0);
        let monitor_gain_db = self.monitor_gain_db.clamp(-24.0, 24.0);
        let path_template = {
            let trimmed = self.path_template.trim();
            if trimmed.is_empty() {
                default_recording_path_template()
            } else {
                trimmed.to_string()
            }
        };

        Self {
            source_device,
            capture_mode,
            loopback_device,
            capture_app_id: self.capture_app_id.trim().to_string(),
            capture_app_name: self.capture_app_name.trim().to_string(),
            capture_app_process: self.capture_app_process.trim().to_string(),
            sample_rate,
            bit_depth,
            channels,
            input_gain_db,
            monitor_enabled: self.monitor_enabled,
            monitor_gain_db,
            countdown_sec: self.countdown_sec.clamp(0, 10),
            auto_normalize: self.auto_normalize,
            auto_stop_at_selection_end: self.auto_stop_at_selection_end,
            path_template,
        }
    }
}
