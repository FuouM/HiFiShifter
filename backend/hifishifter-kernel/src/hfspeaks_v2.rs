//! HFSPeaks v2 multi-level mipmap peak format.
//!
//! Design notes: docs/backend/hifishifter-kernel/hfspeaks_v2.md

use std::io::{Read, Write};

pub const MAGIC: &[u8; 4] = b"HFSP";

/// Current format version.
///
/// v3: peaks are really stored per channel (`min`/`max` are channel-major planes, `channels`
/// extremes per peak). Files up to v2 declared `channels` in the header but held only one
/// cross-channel merged extreme, so reading `channels` times the data hit EOF. Bumping the
/// version rebuilds all old caches.
pub const VERSION: u16 = 3;

/// WFPK IPC payload format version (v2: 28-byte header with channels, per-channel blocks).
pub const WFPK_FORMAT_VERSION: u32 = 2;

pub const MAX_MIPMAP_LEVELS: usize = 3;

/// Default mipmap division factors (tuned for 44.1 kHz). Three-level scheme:
/// - L0 (div=16):   fine, close-up alignment, spp ≤ 512
/// - L1 (div=512):  middle, everyday editing, 512 < spp ≤ 1024
/// - L2 (div=4096): global, preview/navigation, spp > 1024
pub const DEFAULT_DIVISION_FACTORS: [u32; MAX_MIPMAP_LEVELS] = [
    16,   // Level 0: ~2756 peaks/sec at 44.1kHz (fine)
    512,  // Level 1: ~86 peaks/sec at 44.1kHz (middle)
    4096, // Level 2: ~11 peaks/sec at 44.1kHz (global)
];

/// spp (samples_per_pixel) thresholds for level selection.
/// spp ≤ SPP_THRESHOLDS[0] → L0
/// SPP_THRESHOLDS[0] < spp ≤ SPP_THRESHOLDS[1] → L1
/// spp > SPP_THRESHOLDS[1] → L2
pub const SPP_THRESHOLDS: [f64; 2] = [512.0, 1024.0];

#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub struct HfsPeakHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub total_frames: u64,
    pub source_file_size: u64,
    pub source_modified_ns: u64,
    pub mipmap_count: u32,
    pub reserved: [u8; 8],
}

impl Default for HfsPeakHeader {
    fn default() -> Self {
        Self {
            magic: *MAGIC,
            version: VERSION,
            channels: 0,
            sample_rate: 0,
            total_frames: 0,
            source_file_size: 0,
            source_modified_ns: 0,
            mipmap_count: 0,
            reserved: [0; 8],
        }
    }
}

impl HfsPeakHeader {
    pub const SIZE: usize = 48;

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }

        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if &magic != MAGIC {
            return None;
        }

        Some(Self {
            magic,
            version: u16::from_le_bytes([bytes[4], bytes[5]]),
            channels: u16::from_le_bytes([bytes[6], bytes[7]]),
            sample_rate: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            total_frames: u64::from_le_bytes([
                bytes[12], bytes[13], bytes[14], bytes[15], bytes[16], bytes[17], bytes[18],
                bytes[19],
            ]),
            source_file_size: u64::from_le_bytes([
                bytes[20], bytes[21], bytes[22], bytes[23], bytes[24], bytes[25], bytes[26],
                bytes[27],
            ]),
            source_modified_ns: u64::from_le_bytes([
                bytes[28], bytes[29], bytes[30], bytes[31], bytes[32], bytes[33], bytes[34],
                bytes[35],
            ]),
            mipmap_count: u32::from_le_bytes([bytes[36], bytes[37], bytes[38], bytes[39]]),
            reserved: [
                bytes[40], bytes[41], bytes[42], bytes[43], bytes[44], bytes[45], bytes[46],
                bytes[47],
            ],
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];

        buf[0..4].copy_from_slice(&self.magic);
        buf[4..6].copy_from_slice(&self.version.to_le_bytes());
        buf[6..8].copy_from_slice(&self.channels.to_le_bytes());
        buf[8..12].copy_from_slice(&self.sample_rate.to_le_bytes());
        buf[12..20].copy_from_slice(&self.total_frames.to_le_bytes());
        buf[20..28].copy_from_slice(&self.source_file_size.to_le_bytes());
        buf[28..36].copy_from_slice(&self.source_modified_ns.to_le_bytes());
        buf[36..40].copy_from_slice(&self.mipmap_count.to_le_bytes());
        buf[40..48].copy_from_slice(&self.reserved);

        buf
    }
}

/// Header of one mipmap level (16 bytes).
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, Default)]
pub struct MipmapHeader {
    /// Division factor: samples represented by each peak.
    pub division_factor: u32,
    pub peak_count: u32,
    pub data_offset: u64,
}

impl MipmapHeader {
    pub const SIZE: usize = 16;

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }

        Some(Self {
            division_factor: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            peak_count: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            data_offset: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];

        buf[0..4].copy_from_slice(&self.division_factor.to_le_bytes());
        buf[4..8].copy_from_slice(&self.peak_count.to_le_bytes());
        buf[8..16].copy_from_slice(&self.data_offset.to_le_bytes());

        buf
    }
}

/// Peak data of one mipmap level (v3: stored per channel).
///
/// `min`/`max` are channel-major planes: `min[ch * peak_count + p]` is the minimum of peak `p`
/// of channel `ch`. Disk layout = all min values, then all max values, matching
/// [`MipmapData::write_to`] / [`MipmapData::read_from`] one to one.
#[derive(Debug, Clone)]
pub struct MipmapData {
    /// Channel count (part of the data layout).
    pub channels: u16,
    /// Minimum array (channel-major, length = peak_count × channels).
    pub min: Vec<f32>,
    /// Maximum array (channel-major, length = peak_count × channels).
    pub max: Vec<f32>,
}

impl MipmapData {
    pub fn new() -> Self {
        Self {
            channels: 1,
            min: Vec::new(),
            max: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        let ch = self.channels.max(1) as usize;
        self.min.len().min(self.max.len()) / ch
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Min slice of one channel (length = peak_count).
    pub fn channel_min(&self, channel: usize) -> &[f32] {
        let ch = self.channels.max(1) as usize;
        let count = self.len();
        let start = channel.min(ch.saturating_sub(1)) * count;
        &self.min[start..start + count]
    }

    /// Max slice of one channel (length = peak_count).
    pub fn channel_max(&self, channel: usize) -> &[f32] {
        let ch = self.channels.max(1) as usize;
        let count = self.len();
        let start = channel.min(ch.saturating_sub(1)) * count;
        &self.max[start..start + count]
    }

    pub fn data_size(&self) -> usize {
        (self.min.len() + self.max.len()) * 4
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> std::io::Result<()> {
        for &v in &self.min {
            writer.write_all(&v.to_le_bytes())?;
        }
        for &v in &self.max {
            writer.write_all(&v.to_le_bytes())?;
        }
        Ok(())
    }

    pub fn read_from<R: Read>(
        reader: &mut R,
        peak_count: usize,
        channels: u16,
    ) -> std::io::Result<Self> {
        let total_values = peak_count * channels.max(1) as usize;

        let mut min = vec![0.0f32; total_values];
        let mut max = vec![0.0f32; total_values];

        for v in &mut min {
            let mut buf = [0u8; 4];
            reader.read_exact(&mut buf)?;
            *v = f32::from_le_bytes(buf);
        }

        for v in &mut max {
            let mut buf = [0u8; 4];
            reader.read_exact(&mut buf)?;
            *v = f32::from_le_bytes(buf);
        }

        Ok(Self {
            channels: channels.max(1),
            min,
            max,
        })
    }
}

impl Default for MipmapData {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct HfsPeakFile {
    pub header: HfsPeakHeader,
    pub mipmap_headers: Vec<MipmapHeader>,
    pub mipmap_data: Vec<MipmapData>,
}

impl HfsPeakFile {
    pub fn new(
        channels: u16,
        sample_rate: u32,
        total_frames: u64,
        source_file_size: u64,
        source_modified_ns: u64,
    ) -> Self {
        Self {
            header: HfsPeakHeader {
                magic: *MAGIC,
                version: VERSION,
                channels,
                sample_rate,
                total_frames,
                source_file_size,
                source_modified_ns,
                mipmap_count: 0,
                reserved: [0; 8],
            },
            mipmap_headers: Vec::new(),
            mipmap_data: Vec::new(),
        }
    }

    pub fn add_mipmap(&mut self, division_factor: u32, data: MipmapData) {
        let peak_count = data.len() as u32;

        let data_offset = if self.mipmap_headers.is_empty() {
            // The first mipmap data follows all headers
            let header_size = HfsPeakHeader::SIZE as u64;
            let mipmap_headers_size =
                (self.mipmap_headers.len() + 1) as u64 * MipmapHeader::SIZE as u64;
            header_size + mipmap_headers_size
        } else {
            // Later mipmap data follows the previous one
            let last = self.mipmap_headers.last().unwrap();
            last.data_offset + last.peak_count as u64 * self.header.channels as u64 * 8
        };

        self.mipmap_headers.push(MipmapHeader {
            division_factor,
            peak_count,
            data_offset,
        });
        self.mipmap_data.push(data);
        self.header.mipmap_count = self.mipmap_headers.len() as u32;
    }

    /// Selects the best mipmap level for a zoom level.
    ///
    /// # Parameters
    /// - `samples_per_pixel`: samples per pixel
    ///
    /// # Returns
    /// Index of the best mipmap level.
    pub fn select_mipmap_level(&self, samples_per_pixel: f64) -> usize {
        // Pick the best level by spp threshold:
        // spp ≤ 512 → L0 (div=16, fine)
        // 512 < spp ≤ 1024 → L1 (div=512, middle)
        // spp > 1024 → L2 (div=4096, global)
        let max_level = self.mipmap_headers.len().saturating_sub(1);

        if samples_per_pixel <= SPP_THRESHOLDS[0] {
            0
        } else if samples_per_pixel <= SPP_THRESHOLDS[1] {
            1.min(max_level)
        } else {
            2.min(max_level)
        }
    }

    /// Estimated in-memory byte cost of all mipmap vectors.
    pub fn estimated_byte_size(&self) -> u64 {
        // min/max each hold (peak_count × channels) f32 values.
        self.mipmap_data
            .iter()
            .map(|data| (data.min.len() + data.max.len()) as u64)
            .sum::<u64>()
            .saturating_mul(4)
    }

    /// Serializes a mipmap level into the binary wire format.
    ///
    /// Binary protocol (v2, 28-byte header):
    /// ```text
    /// [Header (28 bytes)] [ch0_min] [ch0_max] [ch1_min] [ch1_max] …
    ///
    /// Header:
    ///   bytes 0-3:   magic "WFPK" (4 bytes)
    ///   bytes 4-7:   format_version (u32, little-endian)
    ///   bytes 8-11:  sample_rate (u32, little-endian)
    ///   bytes 12-15: division_factor (u32, little-endian)
    ///   bytes 16-19: peak_count (u32, little-endian)
    ///   bytes 20-23: level (u32, little-endian)
    ///   bytes 24-27: channels (u32, little-endian)
    ///
    /// Per-channel blocks: for each channel first ch_min: peak_count × f32 (little-endian),
    /// then ch_max: peak_count × f32 (little-endian).
    /// ```
    pub fn to_binary_level(&self, level: usize) -> Vec<u8> {
        let level = level.min(self.mipmap_data.len().saturating_sub(1));
        if self.mipmap_data.is_empty() {
            return Vec::new();
        }

        let data = &self.mipmap_data[level];
        let mh = &self.mipmap_headers[level];
        let count = data.len();
        let channels = data.channels.max(1) as usize;
        let mut buf = Vec::with_capacity(28 + count * channels * 8);

        // Header (28 bytes)
        buf.extend_from_slice(b"WFPK");
        buf.extend_from_slice(&WFPK_FORMAT_VERSION.to_le_bytes());
        buf.extend_from_slice(&self.header.sample_rate.to_le_bytes());
        buf.extend_from_slice(&mh.division_factor.to_le_bytes());
        buf.extend_from_slice(&(count as u32).to_le_bytes());
        buf.extend_from_slice(&(level as u32).to_le_bytes());
        buf.extend_from_slice(&(data.channels as u32).to_le_bytes());

        // Per-channel blocks: ch0_min / ch0_max / ch1_min / ch1_max …
        for ch in 0..channels {
            for &v in data.channel_min(ch) {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            for &v in data.channel_max(ch) {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }

        buf
    }
}

/// Byte-budgeted in-memory cache for decoded peak files.
///
/// Entries whose Arc is still held outside the cache are treated as pinned;
/// eviction skips them until the external owner drops its reference.
#[derive(Debug)]
pub struct WaveformPeakCache {
    entries: Vec<(String, std::sync::Arc<HfsPeakFile>, u64)>,
    total_bytes: u64,
    budget_bytes: u64,
}

impl Default for WaveformPeakCache {
    fn default() -> Self {
        Self::new(256 * 1024 * 1024)
    }
}

impl WaveformPeakCache {
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            entries: Vec::new(),
            total_bytes: 0,
            budget_bytes: budget_bytes.max(1),
        }
    }

    pub fn get(&mut self, source_path: &str) -> Option<std::sync::Arc<HfsPeakFile>> {
        let index = self
            .entries
            .iter()
            .position(|(key, _, _)| key == source_path)?;
        let value = self.entries[index].1.clone();
        self.entries.remove(index);
        self.entries.push((
            source_path.to_string(),
            value.clone(),
            value.estimated_byte_size(),
        ));
        Some(value)
    }

    pub fn insert(&mut self, source_path: &str, value: std::sync::Arc<HfsPeakFile>) {
        self.remove(source_path);
        let weight = value.estimated_byte_size();
        self.entries.push((source_path.to_string(), value, weight));
        self.total_bytes = self.total_bytes.saturating_add(weight);
        self.enforce_budget();
    }

    pub fn remove(&mut self, source_path: &str) -> bool {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(key, _, _)| key == source_path)
        {
            let (_, _, weight) = self.entries.remove(index);
            self.total_bytes = self.total_bytes.saturating_sub(weight);
            return true;
        }
        false
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    // Cache introspection accessors: used by unit tests and diagnostics;
    // no callers in non-test builds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    fn enforce_budget(&mut self) {
        while self.total_bytes > self.budget_bytes && !self.entries.is_empty() {
            let mut evict_index = None;
            for (index, (_, value, _)) in self.entries.iter().enumerate() {
                if std::sync::Arc::strong_count(value) <= 1 {
                    evict_index = Some(index);
                    break;
                }
            }
            let Some(index) = evict_index else { break };
            let (_, _, weight) = self.entries.remove(index);
            self.total_bytes = self.total_bytes.saturating_sub(weight);
        }
    }
}

/// Computes the mipmap division factors for a sample rate.
pub fn calculate_division_factors(sample_rate: u32) -> Vec<u32> {
    // Scale relative to the 44100 Hz baseline
    let base_rate = 44100.0;
    let scale = sample_rate as f64 / base_rate;

    DEFAULT_DIVISION_FACTORS
        .iter()
        .map(|&d| (d as f64 * scale).round() as u32)
        .collect()
}

// ============== Multi-level mipmap peak computation ==============

use std::path::Path;

/// Per-channel accumulator of one level.
struct LevelAccumulator {
    /// Running min per channel (length = channels).
    acc_min: Vec<f32>,
    /// Running max per channel (length = channels).
    acc_max: Vec<f32>,
    frame_count: usize,
}

/// Multi-level mipmap peak calculator (v3: per channel).
///
/// Keeps only the derived state needed to drive the computation (division factors +
/// per-level accumulators). Sample rate / channel count / total frames are construction-time
/// inputs and are not stored as fields; nothing would read them.
pub struct MipmapPeakCalculator {
    division_factors: Vec<u32>,
    accumulators: Vec<LevelAccumulator>,
}

impl MipmapPeakCalculator {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let division_factors = calculate_division_factors(sample_rate);
        let ch = channels.max(1) as usize;
        let accumulators = division_factors
            .iter()
            .map(|_| LevelAccumulator {
                acc_min: vec![f32::INFINITY; ch],
                acc_max: vec![f32::NEG_INFINITY; ch],
                frame_count: 0,
            })
            .collect();

        Self {
            division_factors,
            accumulators,
        }
    }

    /// Processes one frame.
    ///
    /// # Parameters
    /// - `frame_min`: per-channel minimum of this frame (length = channels)
    /// - `frame_max`: per-channel maximum of this frame (length = channels)
    /// - `output_callback`: called when a level completes a peak
    ///   (arguments: level_idx, per-channel min slice, per-channel max slice)
    pub fn process_frame<F: FnMut(usize, &[f32], &[f32])>(
        &mut self,
        frame_min: &[f32],
        frame_max: &[f32],
        output_callback: &mut F,
    ) {
        for (level_idx, acc) in self.accumulators.iter_mut().enumerate() {
            for (c, &v) in frame_min.iter().enumerate() {
                if v < acc.acc_min[c] {
                    acc.acc_min[c] = v;
                }
            }
            for (c, &v) in frame_max.iter().enumerate() {
                if v > acc.acc_max[c] {
                    acc.acc_max[c] = v;
                }
            }
            acc.frame_count += 1;

            let divisor = self.division_factors[level_idx] as usize;
            if acc.frame_count >= divisor {
                for v in acc.acc_min.iter_mut() {
                    *v = if v.is_finite() { *v } else { 0.0 };
                }
                for v in acc.acc_max.iter_mut() {
                    *v = if v.is_finite() { *v } else { 0.0 };
                }
                output_callback(level_idx, &acc.acc_min, &acc.acc_max);

                for v in acc.acc_min.iter_mut() {
                    *v = f32::INFINITY;
                }
                for v in acc.acc_max.iter_mut() {
                    *v = f32::NEG_INFINITY;
                }
                acc.frame_count = 0;
            }
        }
    }

    pub fn flush<F: FnMut(usize, &[f32], &[f32])>(&mut self, mut output_callback: F) {
        for (level_idx, acc) in self.accumulators.iter_mut().enumerate() {
            if acc.frame_count > 0 {
                for v in acc.acc_min.iter_mut() {
                    *v = if v.is_finite() { *v } else { 0.0 };
                }
                for v in acc.acc_max.iter_mut() {
                    *v = if v.is_finite() { *v } else { 0.0 };
                }
                output_callback(level_idx, &acc.acc_min, &acc.acc_max);

                for v in acc.acc_min.iter_mut() {
                    *v = f32::INFINITY;
                }
                for v in acc.acc_max.iter_mut() {
                    *v = f32::NEG_INFINITY;
                }
                acc.frame_count = 0;
            }
        }
    }
}

/// Per-channel peak output buffer (channel-major, finally builds a [`MipmapData`]).
struct PerChannelPeakBuffer {
    channels: usize,
    /// min[channel][peak]
    min: Vec<Vec<f32>>,
    /// max[channel][peak]
    max: Vec<Vec<f32>>,
}

impl PerChannelPeakBuffer {
    fn new(channels: u16) -> Self {
        let ch = channels.max(1) as usize;
        Self {
            channels: ch,
            min: (0..ch).map(|_| Vec::new()).collect(),
            max: (0..ch).map(|_| Vec::new()).collect(),
        }
    }

    fn push(&mut self, ch_min: &[f32], ch_max: &[f32]) {
        for (c, &v) in ch_min.iter().enumerate().take(self.channels) {
            self.min[c].push(v);
        }
        for (c, &v) in ch_max.iter().enumerate().take(self.channels) {
            self.max[c].push(v);
        }
    }

    fn into_mipmap_data(self) -> MipmapData {
        let peak_count = self.min.first().map(|v| v.len()).unwrap_or(0);
        let mut min = Vec::with_capacity(peak_count * self.channels);
        let mut max = Vec::with_capacity(peak_count * self.channels);
        for ch in 0..self.channels {
            min.extend_from_slice(&self.min[ch]);
            max.extend_from_slice(&self.max[ch]);
        }
        MipmapData {
            channels: self.channels as u16,
            min,
            max,
        }
    }
}

/// Computes multi-level mipmap peaks from an audio file.
///
/// Supports WAV (via hound) and other formats (via symphonia).
///
/// # Parameters
/// - `progress_cb`: optional progress callback taking a 0.0~1.0 value
pub fn compute_mipmap_peaks(path: &Path) -> Result<HfsPeakFile, String> {
    compute_mipmap_peaks_with_progress(path, None::<fn(f32)>)
}

pub fn compute_mipmap_peaks_with_progress<F: FnMut(f32)>(
    path: &Path,
    mut progress_cb: Option<F>,
) -> Result<HfsPeakFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let source_file_size = meta.len();
    let source_modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);

    // Try hound for WAV files
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);

    if is_wav {
        if let Ok(peaks) =
            compute_mipmap_peaks_hound(path, source_file_size, source_modified_ns, &mut progress_cb)
        {
            return Ok(peaks);
        }
    }

    // Other formats (including audio tracks in video containers) go through Symphonia.
    compute_mipmap_peaks_media(path, source_file_size, source_modified_ns, &mut progress_cb)
}

fn compute_mipmap_peaks_hound<F: FnMut(f32)>(
    path: &Path,
    source_file_size: u64,
    source_modified_ns: u64,
    progress_cb: &mut Option<F>,
) -> Result<HfsPeakFile, String> {
    use hound::{SampleFormat, WavReader};

    let reader = WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();

    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err("invalid wav spec".to_string());
    }

    let channels = spec.channels;
    let total_frames = reader.duration() as u64;
    let sample_rate = spec.sample_rate;

    let division_factors = calculate_division_factors(sample_rate);
    let mut output_buffers: Vec<PerChannelPeakBuffer> = division_factors
        .iter()
        .map(|_| PerChannelPeakBuffer::new(channels))
        .collect();

    let mut calculator = MipmapPeakCalculator::new(sample_rate, channels);

    let mut reader = WavReader::open(path).map_err(|e| e.to_string())?;

    let mut output_callback = |level: usize, min: &[f32], max: &[f32]| {
        if level < output_buffers.len() {
            output_buffers[level].push(min, max);
        }
    };

    let mut frames_processed: u64 = 0;
    let progress_interval = (total_frames / 20).max(1); // report about every 5%

    // Per-frame per-channel extremes scratch (reused to avoid per-frame allocation)
    let ch_usize = channels.max(1) as usize;
    let mut frame_min = vec![0.0f32; ch_usize];
    let mut frame_max = vec![0.0f32; ch_usize];

    match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => {
            let mut buf = vec![0i16; ch_usize];
            let mut i = 0usize;
            for s in reader.samples::<i16>() {
                buf[i] = s.map_err(|e| e.to_string())?;
                i += 1;
                if i >= ch_usize {
                    i = 0;
                    frame_channel_extremes_i16(&buf, &mut frame_min, &mut frame_max);
                    calculator.process_frame(&frame_min, &frame_max, &mut output_callback);
                    frames_processed += 1;
                    if frames_processed.is_multiple_of(progress_interval) {
                        if let Some(cb) = progress_cb.as_mut() {
                            cb(frames_processed as f32 / total_frames.max(1) as f32);
                        }
                    }
                }
            }
        }
        (SampleFormat::Int, 24) => {
            let denom = (1u32 << 23) as f32;
            let mut buf = vec![0i32; ch_usize];
            let mut i = 0usize;
            for s in reader.samples::<i32>() {
                buf[i] = s.map_err(|e| e.to_string())?;
                i += 1;
                if i >= ch_usize {
                    i = 0;
                    frame_channel_extremes_i32(&buf, denom, &mut frame_min, &mut frame_max);
                    calculator.process_frame(&frame_min, &frame_max, &mut output_callback);
                    frames_processed += 1;
                    if frames_processed.is_multiple_of(progress_interval) {
                        if let Some(cb) = progress_cb.as_mut() {
                            cb(frames_processed as f32 / total_frames.max(1) as f32);
                        }
                    }
                }
            }
        }
        (SampleFormat::Int, 32) => {
            let mut buf = vec![0i32; ch_usize];
            let mut i = 0usize;
            for s in reader.samples::<i32>() {
                buf[i] = s.map_err(|e| e.to_string())?;
                i += 1;
                if i >= ch_usize {
                    i = 0;
                    frame_channel_extremes_i32(
                        &buf,
                        i32::MAX as f32,
                        &mut frame_min,
                        &mut frame_max,
                    );
                    calculator.process_frame(&frame_min, &frame_max, &mut output_callback);
                    frames_processed += 1;
                    if frames_processed.is_multiple_of(progress_interval) {
                        if let Some(cb) = progress_cb.as_mut() {
                            cb(frames_processed as f32 / total_frames.max(1) as f32);
                        }
                    }
                }
            }
        }
        (SampleFormat::Float, 32) => {
            let mut buf = vec![0f32; ch_usize];
            let mut i = 0usize;
            for s in reader.samples::<f32>() {
                buf[i] = s.map_err(|e| e.to_string())?;
                i += 1;
                if i >= ch_usize {
                    i = 0;
                    frame_channel_extremes_f32(&buf, &mut frame_min, &mut frame_max);
                    calculator.process_frame(&frame_min, &frame_max, &mut output_callback);
                    frames_processed += 1;
                    if frames_processed.is_multiple_of(progress_interval) {
                        if let Some(cb) = progress_cb.as_mut() {
                            cb(frames_processed as f32 / total_frames.max(1) as f32);
                        }
                    }
                }
            }
        }
        _ => return Err("unsupported wav format".to_string()),
    }

    calculator.flush(&mut output_callback);

    let mut file = HfsPeakFile::new(
        channels,
        sample_rate,
        total_frames,
        source_file_size,
        source_modified_ns,
    );

    for (level_idx, buffer) in output_buffers.into_iter().enumerate() {
        file.add_mipmap(division_factors[level_idx], buffer.into_mipmap_data());
    }

    Ok(file)
}

/// Computes multi-level peaks of non-WAV media (audio and video containers) with Symphonia.
fn compute_mipmap_peaks_media<F: FnMut(f32)>(
    path: &Path,
    source_file_size: u64,
    source_modified_ns: u64,
    progress_cb: &mut Option<F>,
) -> Result<HfsPeakFile, String> {
    let probe = crate::media::probe_media(path, 0, None)
        .ok_or_else(|| "symphonia media probe failed".to_string())?;
    let sample_rate = probe.sample_rate.max(1);
    let channels = probe.channels.max(1);
    let total_frames = probe.total_frames;

    let division_factors = calculate_division_factors(sample_rate);
    let mut output_buffers: Vec<PerChannelPeakBuffer> = division_factors
        .iter()
        .map(|_| PerChannelPeakBuffer::new(channels))
        .collect();
    let mut calculator = MipmapPeakCalculator::new(sample_rate, channels);

    let mut output_callback = |level: usize, min: &[f32], max: &[f32]| {
        if level < output_buffers.len() {
            output_buffers[level].push(min, max);
        }
    };

    let mut frames_processed: u64 = 0;
    let progress_interval = if total_frames > 0 {
        (total_frames / 20).max(1)
    } else {
        44100
    };

    // Per-frame per-channel extremes scratch (reused to avoid per-frame allocation)
    let mut frame_min = vec![0.0f32; channels.max(1) as usize];
    let mut frame_max = vec![0.0f32; channels.max(1) as usize];

    crate::media::visit_media_audio_frames(
        path,
        Some(probe.audio_stream_index),
        |frame, _rate, ch| {
            let ch = ch.max(1) as usize;
            let frames = frame.len() / ch;
            for f in 0..frames {
                let base = f * ch;
                for (c, slot) in frame_min.iter_mut().enumerate() {
                    let v = if c < ch {
                        frame.get(base + c).copied().unwrap_or(0.0)
                    } else {
                        // Zero-fill when fewer channels are reported than buffer slots, so the
                        // previous frame's extremes do not linger.
                        0.0
                    };
                    *slot = v;
                    frame_max[c] = v;
                }
                calculator.process_frame(&frame_min, &frame_max, &mut output_callback);
                frames_processed += 1;
                if frames_processed.is_multiple_of(progress_interval) {
                    if let Some(cb) = progress_cb.as_mut() {
                        if total_frames > 0 {
                            cb(frames_processed as f32 / total_frames as f32);
                        } else {
                            let estimated_total = source_file_size / ((channels as u64) * 4).max(1);
                            cb((frames_processed as f32 / estimated_total as f32).min(0.99));
                        }
                    }
                }
            }
            Ok(())
        },
    )?;

    calculator.flush(&mut output_callback);

    let mut file = HfsPeakFile::new(
        channels,
        sample_rate,
        total_frames,
        source_file_size,
        source_modified_ns,
    );

    for (level_idx, buffer) in output_buffers.into_iter().enumerate() {
        file.add_mipmap(division_factors[level_idx], buffer.into_mipmap_data());
    }

    Ok(file)
}

/// Per-channel extremes of an i16 frame buffer (v3).
fn frame_channel_extremes_i16(buf: &[i16], out_min: &mut [f32], out_max: &mut [f32]) {
    for (c, &x) in buf.iter().enumerate().take(out_min.len()) {
        let v = x as f32 / i16::MAX as f32;
        out_min[c] = v;
        out_max[c] = v;
    }
}

/// Per-channel extremes of an i32 frame buffer (v3).
fn frame_channel_extremes_i32(buf: &[i32], denom: f32, out_min: &mut [f32], out_max: &mut [f32]) {
    for (c, &x) in buf.iter().enumerate().take(out_min.len()) {
        let v = x as f32 / denom;
        out_min[c] = v;
        out_max[c] = v;
    }
}

/// Per-channel extremes of an f32 frame buffer (v3).
fn frame_channel_extremes_f32(buf: &[f32], out_min: &mut [f32], out_max: &mut [f32]) {
    for (c, &v) in buf.iter().enumerate().take(out_min.len()) {
        out_min[c] = v;
        out_max[c] = v;
    }
}

use std::fs::File;
use std::io::{BufReader, BufWriter};

impl HfsPeakFile {
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // Write a temp file, then rename atomically
        let tmp_path = path.with_extension("hfspeaks.tmp");
        let file = File::create(&tmp_path)?;
        let mut writer = BufWriter::new(file);

        writer.write_all(&self.header.to_bytes())?;

        for mh in &self.mipmap_headers {
            writer.write_all(&mh.to_bytes())?;
        }

        for data in &self.mipmap_data {
            data.write_to(&mut writer)?;
        }

        writer.flush()?;
        drop(writer);

        std::fs::rename(&tmp_path, path)?;

        Ok(())
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);

        let mut header_buf = [0u8; HfsPeakHeader::SIZE];
        reader.read_exact(&mut header_buf)?;

        let header = HfsPeakHeader::from_bytes(&header_buf).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header")
        })?;

        if &header.magic != MAGIC {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid magic",
            ));
        }
        if header.version > VERSION {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported version",
            ));
        }

        let mipmap_count = header.mipmap_count as usize;
        let mut mipmap_headers = Vec::with_capacity(mipmap_count);

        for _ in 0..mipmap_count {
            let mut mh_buf = [0u8; MipmapHeader::SIZE];
            reader.read_exact(&mut mh_buf)?;
            let mh = MipmapHeader::from_bytes(&mh_buf).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid mipmap header")
            })?;
            mipmap_headers.push(mh);
        }

        let mut mipmap_data = Vec::with_capacity(mipmap_count);
        for mh in &mipmap_headers {
            let data = MipmapData::read_from(&mut reader, mh.peak_count as usize, header.channels)?;
            mipmap_data.push(data);
        }

        Ok(Self {
            header,
            mipmap_headers,
            mipmap_data,
        })
    }

    /// Loads from a file, reading only the given level's mipmap data.
    /// For on-demand loading to reduce memory use.
    pub fn load_mipmap_level(
        path: &Path,
        level: usize,
    ) -> std::io::Result<(HfsPeakHeader, MipmapHeader, MipmapData)> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);

        let mut header_buf = [0u8; HfsPeakHeader::SIZE];
        reader.read_exact(&mut header_buf)?;

        let header = HfsPeakHeader::from_bytes(&header_buf).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header")
        })?;

        if level >= header.mipmap_count as usize {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "level out of range",
            ));
        }

        let mipmap_count = header.mipmap_count as usize;
        let mut mipmap_headers = Vec::with_capacity(mipmap_count);

        for _ in 0..mipmap_count {
            let mut mh_buf = [0u8; MipmapHeader::SIZE];
            reader.read_exact(&mut mh_buf)?;
            let mh = MipmapHeader::from_bytes(&mh_buf).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid mipmap header")
            })?;
            mipmap_headers.push(mh);
        }

        let target_mh = &mipmap_headers[level];

        let current_pos = HfsPeakHeader::SIZE + mipmap_count * MipmapHeader::SIZE;
        let target_pos = target_mh.data_offset;

        if target_pos > current_pos as u64 {
            // Skip the data of earlier levels
            let skip_bytes = target_pos - current_pos as u64;
            std::io::copy(&mut reader.by_ref().take(skip_bytes), &mut std::io::sink())?;
        }

        let data =
            MipmapData::read_from(&mut reader, target_mh.peak_count as usize, header.channels)?;

        Ok((header, *target_mh, data))
    }
}

use std::path::PathBuf;

/// Cache clear statistics (formerly waveform_disk_cache::ClearStats).
#[derive(Debug, Clone, Copy)]
pub struct ClearStats {
    pub removed_files: u64,
    pub removed_bytes: u64,
}

/// Default cache directory path (formerly waveform_disk_cache::default_cache_dir).
pub fn default_cache_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("peaks");
        }
    }
    std::env::temp_dir()
        .join("hifishifter")
        .join("waveform_peaks_cache")
}

/// Ensures the directory exists (formerly waveform_disk_cache::ensure_dir).
pub fn ensure_cache_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())
}

/// Clears .hfspeaks files in the cache directory (formerly waveform_disk_cache::clear_dir).
pub fn clear_cache_dir(dir: &Path) -> ClearStats {
    let mut removed_files = 0u64;
    let mut removed_bytes = 0u64;

    let entries = match std::fs::read_dir(dir) {
        Ok(v) => v,
        Err(_) => {
            return ClearStats {
                removed_files,
                removed_bytes,
            }
        }
    };

    for e in entries.flatten() {
        let p = e.path();
        if p.is_file() {
            let is_peaks = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("hfspeaks"))
                .unwrap_or(false);
            if !is_peaks {
                continue;
            }
            if let Ok(meta) = e.metadata() {
                removed_bytes = removed_bytes.saturating_add(meta.len());
            }
            if std::fs::remove_file(&p).is_ok() {
                removed_files = removed_files.saturating_add(1);
            }
        }
    }

    ClearStats {
        removed_files,
        removed_bytes,
    }
}

pub struct HfsPeaksCache {
    cache_dir: PathBuf,
}

impl HfsPeaksCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    pub fn ensure_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.cache_dir)
    }

    /// Computes the cache file path.
    ///
    /// The cache key is a hash of file path + size + modification time.
    pub fn cache_file_path(&self, source_path: &Path) -> PathBuf {
        let canonical = source_path
            .canonicalize()
            .unwrap_or_else(|_| source_path.to_path_buf());
        let (len, mtime_ns) = get_metadata_fingerprint(&canonical);

        let mut hasher = blake3::Hasher::new();
        hasher.update(canonical.to_string_lossy().as_bytes());
        hasher.update(b"\n");
        hasher.update(&len.to_le_bytes());
        hasher.update(&mtime_ns.to_le_bytes());
        hasher.update(&VERSION.to_le_bytes());

        let hash = hasher.finalize();
        let name = format!("{}.hfspeaks", hash.to_hex());
        self.cache_dir.join(name)
    }

    pub fn try_load(&self, source_path: &Path) -> Option<HfsPeakFile> {
        let cache_path = self.cache_file_path(source_path);

        if !cache_path.exists() {
            return None;
        }

        let file = HfsPeakFile::load(&cache_path).ok()?;

        let (current_len, current_mtime) = get_metadata_fingerprint(source_path);
        if file.header.source_file_size != current_len
            || file.header.source_modified_ns != current_mtime
        {
            // The source file changed; the cache is invalid
            return None;
        }

        Some(file)
    }

    pub fn save(&self, source_path: &Path, peaks: &HfsPeakFile) -> std::io::Result<()> {
        self.ensure_dir()?;
        let cache_path = self.cache_file_path(source_path);
        peaks.save(&cache_path)
    }

    /// Gets or computes peak data.
    ///
    /// Loads from the cache first; when absent, computes and saves.
    pub fn get_or_compute(&self, source_path: &Path) -> Result<HfsPeakFile, String> {
        if let Some(cached) = self.try_load(source_path) {
            return Ok(cached);
        }

        let peaks = compute_mipmap_peaks(source_path)?;

        if let Err(e) = self.save(source_path, &peaks) {
            log::error!("Warning: failed to save peaks cache: {}", e);
        }

        Ok(peaks)
    }

    pub fn clear(&self) -> std::io::Result<(u64, u64)> {
        let mut removed_files = 0u64;
        let mut removed_bytes = 0u64;

        if !self.cache_dir.exists() {
            return Ok((removed_files, removed_bytes));
        }

        for entry in std::fs::read_dir(&self.cache_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_file() {
                let is_peaks = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("hfspeaks"))
                    .unwrap_or(false);

                if is_peaks {
                    if let Ok(meta) = entry.metadata() {
                        removed_bytes += meta.len();
                    }
                    if std::fs::remove_file(&path).is_ok() {
                        removed_files += 1;
                    }
                }
            }
        }

        Ok((removed_files, removed_bytes))
    }
}

fn get_metadata_fingerprint(path: &Path) -> (u64, u64) {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return (0, 0),
    };

    let len = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);

    (len, mtime_ns)
}

#[cfg(test)]
mod waveform_tile_tests;
