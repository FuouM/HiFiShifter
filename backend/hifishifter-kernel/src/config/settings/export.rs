//! Export audio settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/export.md

/// Export audio settings (persisted to app_config.json): output directory and file name per
/// export type; enum fields are strings parsed leniently by `crate::encode` (`from_name`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettings {
    #[serde(default)]
    pub project_output_dir: Option<String>,
    #[serde(default)]
    pub project_file_name: Option<String>,
    #[serde(default)]
    pub separated_output_dir: Option<String>,
    #[serde(default)]
    pub separated_file_name_pattern: Option<String>,
    #[serde(default = "default_export_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_export_bit_depth")]
    pub bit_depth: u32,
    /// Output format: "wav" | "mp3" | "flac" (default wav).
    #[serde(default)]
    pub format: Option<String>,
    /// Export channels: "stereo" | "mono" (default stereo).
    #[serde(default)]
    pub channel_mode: Option<String>,
    /// Dither: "none" | "tpdf" (default none).
    #[serde(default)]
    pub dither: Option<String>,
    /// MP3 bitrate mode: "cbr" | "vbr" (default vbr).
    #[serde(default)]
    pub mp3_mode: Option<String>,
    #[serde(default)]
    pub mp3_bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub mp3_vbr_quality_index: Option<u8>,
    #[serde(default)]
    pub mp3_tags: Option<crate::encode::Mp3Tags>,
    /// FLAC bit depth: "i16" | "i24" (default i24).
    #[serde(default)]
    pub flac_bit_depth: Option<String>,
    #[serde(default)]
    pub flac_compression_level: Option<u8>,
}

fn default_export_sample_rate() -> u32 {
    48_000
}

fn default_export_bit_depth() -> u32 {
    32
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            project_output_dir: None,
            project_file_name: None,
            separated_output_dir: None,
            separated_file_name_pattern: None,
            sample_rate: default_export_sample_rate(),
            bit_depth: default_export_bit_depth(),
            format: None,
            channel_mode: None,
            dither: None,
            mp3_mode: None,
            mp3_bitrate_kbps: None,
            mp3_vbr_quality_index: None,
            mp3_tags: None,
            flac_bit_depth: None,
            flac_compression_level: None,
        }
    }
}
