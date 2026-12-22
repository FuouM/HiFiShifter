//! VocalShifter binary format (.vshp / .vsp): block tags, intermediate structs, the system
//! text encoding and the block parser.

// ─── block identifiers (8 bytes each) ───

pub(super) const TAG_PRJP: [u8; 8] = [0x50, 0x52, 0x4A, 0x50, 0x00, 0x01, 0x00, 0x00];
pub(super) const TAG_TRKP: [u8; 8] = [0x54, 0x52, 0x4B, 0x50, 0x00, 0x01, 0x00, 0x00];
pub(super) const TAG_ITMP: [u8; 8] = [0x49, 0x54, 0x4D, 0x50, 0x00, 0x02, 0x00, 0x00];
pub(super) const TAG_ITMP_EXT: [u8; 8] = [0x49, 0x74, 0x6D, 0x70, 0x00, 0x01, 0x00, 0x00]; // Itmp
pub(super) const TAG_CTRP: [u8; 8] = [0x43, 0x74, 0x72, 0x70, 0x60, 0x00, 0x00, 0x00];
pub(super) const TAG_TIME: [u8; 8] = [0x54, 0x69, 0x6D, 0x65, 0x10, 0x00, 0x00, 0x00];

pub(super) const PRJP_DATA_SIZE: usize = 0x100;
pub(super) const TRKP_DATA_SIZE: usize = 0x100;
pub(super) const ITMP_DATA_SIZE: usize = 0x200;
pub(super) const ITMP_EXT_DATA_SIZE: usize = 0x100;
pub(super) const CTRP_DATA_SIZE: usize = 0x60;
pub(super) const TIME_DATA_SIZE: usize = 0x10;

pub(super) const FILE_HEADER_SIZE: usize = 16;
pub(super) const MAGIC: [u8; 4] = [0x56, 0x53, 0x50, 0x44]; // "VSPD"

// ─── parsed intermediate data structures ───

#[derive(Debug, Clone)]
pub(super) struct VspProject {
    pub(super) sample_rate: u32,
    pub(super) time_sig_num: i32,
    pub(super) bpm: f64,
}

#[derive(Debug, Clone)]
pub(super) struct VspTrack {
    pub(super) name: String,
    pub(super) volume: f64,
    pub(super) muted: bool,
    pub(super) solo: bool,
    pub(super) selected: bool,
    pub(super) _inverted: bool,
}

#[derive(Debug, Clone)]
pub(super) struct VspItemBase {
    pub(super) audio_path: String,
    pub(super) track_index: i32,
    pub(super) selected: bool,
    pub(super) start_sample: f64,
}

#[derive(Debug, Clone)]
pub(super) struct VspItemExt {
    pub(super) algo_type: i16,
    pub(super) pitch_points: Vec<VspPitchPoint>,
    pub(super) time_markers: Vec<VspTimeMarker>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct VspPitchPoint {
    pub(super) disabled: bool,
    pub(super) pitch: i16,    // PIT (offset 22)
    pub(super) formant: i16,  // FRM (offset 24)
    pub(super) bre: i16,      // BRE (offset 26)
    pub(super) dyn_orig: f64, // *DYN (offset 32)
    pub(super) dyn_edit: f64, // DYN (offset 40)
    pub(super) vol: f64,      // VOL (offset 48)
    pub(super) pan: f64,      // PAN (offset 56)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct VspTimeMarker {
    pub(super) original_pos: f64,
    pub(super) new_pos: f64,
}

// ─── system encoding detection ───

/// Decodes a byte string in the system local encoding into UTF-8. VocalShifter uses the system
/// ANSI encoding (often GBK or Shift-JIS on Windows).
pub(super) fn decode_local_string(bytes: &[u8]) -> String {
    // Find the null terminator
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let raw = &bytes[..end];

    // Use the system encoding
    let encoding = get_system_encoding();
    let (result, _, _) = encoding.decode(raw);
    result.to_string()
}

#[cfg(windows)]
pub(super) fn get_system_encoding() -> &'static encoding_rs::Encoding {
    extern "system" {
        fn GetACP() -> u32;
    }
    let cp = unsafe { GetACP() };
    match cp {
        936 | 54936 => encoding_rs::GBK,
        932 => encoding_rs::SHIFT_JIS,
        950 => encoding_rs::BIG5,
        949 => encoding_rs::EUC_KR,
        1252 => encoding_rs::WINDOWS_1252,
        _ => encoding_rs::SHIFT_JIS, // VocalShifter defaults to Shift-JIS
    }
}

#[cfg(not(windows))]
pub(super) fn get_system_encoding() -> &'static encoding_rs::Encoding {
    encoding_rs::SHIFT_JIS
}

// ─── binary reading helpers ───

pub(super) struct BinReader<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn peek_bytes(&self, n: usize) -> Option<&'a [u8]> {
        if self.pos + n <= self.data.len() {
            Some(&self.data[self.pos..self.pos + n])
        } else {
            None
        }
    }

    fn skip(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.data.len());
    }

    fn read_bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.pos + n <= self.data.len() {
            let slice = &self.data[self.pos..self.pos + n];
            self.pos += n;
            Some(slice)
        } else {
            None
        }
    }
}

// ─── read values at an offset inside a data block (without moving the main cursor) ───

pub(super) fn read_i16_at(data: &[u8], offset: usize) -> Option<i16> {
    if offset + 2 > data.len() {
        return None;
    }
    Some(i16::from_le_bytes([data[offset], data[offset + 1]]))
}

pub(super) fn read_i32_at(data: &[u8], offset: usize) -> Option<i32> {
    if offset + 4 > data.len() {
        return None;
    }
    Some(i32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]))
}

pub(super) fn read_f64_at(data: &[u8], offset: usize) -> Option<f64> {
    if offset + 8 > data.len() {
        return None;
    }
    Some(f64::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ]))
}

// ─── file parsing ───

/// Parses a VocalShifter project file (.vshp / .vsp) into the intermediate structure.
pub(super) fn parse_vsp_file(
    data: &[u8],
) -> Result<(VspProject, Vec<VspTrack>, Vec<VspItemBase>, Vec<VspItemExt>), String> {
    // 2.1 File header validation
    if data.len() < FILE_HEADER_SIZE {
        return Err("File too small to be a valid VocalShifter project".into());
    }
    if data[0..4] != MAGIC {
        return Err("Invalid file header: expected VSPD magic bytes".into());
    }
    // Total file size (last 4 bytes of the 12 bytes after the header)
    let _file_size = i32::from_le_bytes([data[12], data[13], data[14], data[15]]);

    let mut project: Option<VspProject> = None;
    let mut tracks: Vec<VspTrack> = Vec::new();
    let mut item_bases: Vec<VspItemBase> = Vec::new();
    let mut item_exts: Vec<VspItemExt> = Vec::new();

    let mut reader = BinReader::new(data);
    reader.skip(FILE_HEADER_SIZE);

    while reader.remaining() >= 8 {
        let tag = match reader.peek_bytes(8) {
            Some(t) => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(t);
                arr
            }
            None => break,
        };

        if tag == TAG_PRJP {
            reader.skip(8);
            if let Some(block_data) = reader.read_bytes(PRJP_DATA_SIZE) {
                project = Some(parse_prjp(block_data));
            }
        } else if tag == TAG_TRKP {
            reader.skip(8);
            if let Some(block_data) = reader.read_bytes(TRKP_DATA_SIZE) {
                tracks.push(parse_trkp(block_data));
            }
        } else if tag == TAG_ITMP {
            reader.skip(8);
            if let Some(block_data) = reader.read_bytes(ITMP_DATA_SIZE) {
                item_bases.push(parse_itmp(block_data));
            }
        } else if tag == TAG_ITMP_EXT {
            reader.skip(8);
            if let Some(block_data) = reader.read_bytes(ITMP_EXT_DATA_SIZE) {
                let mut ext = parse_itmp_ext(block_data);

                // Read the following Ctrp and Time blocks
                loop {
                    if reader.remaining() < 8 {
                        break;
                    }
                    let sub_tag = match reader.peek_bytes(8) {
                        Some(t) => {
                            let mut arr = [0u8; 8];
                            arr.copy_from_slice(t);
                            arr
                        }
                        None => break,
                    };

                    if sub_tag == TAG_CTRP {
                        reader.skip(8);
                        if let Some(ctrp_data) = reader.read_bytes(CTRP_DATA_SIZE) {
                            ext.pitch_points.push(parse_ctrp(ctrp_data));
                        }
                    } else if sub_tag == TAG_TIME {
                        reader.skip(8);
                        if let Some(time_data) = reader.read_bytes(TIME_DATA_SIZE) {
                            ext.time_markers.push(parse_time_marker(time_data));
                        }
                    } else {
                        break;
                    }
                }

                item_exts.push(ext);
            }
        } else {
            // Unknown block: skip 8 bytes and continue
            reader.skip(8);
        }
    }

    let project = project.ok_or("Missing PRJP block: no project information found")?;
    Ok((project, tracks, item_bases, item_exts))
}

pub(super) fn parse_prjp(data: &[u8]) -> VspProject {
    VspProject {
        sample_rate: read_i32_at(data, 16).unwrap_or(44100) as u32,
        time_sig_num: read_i32_at(data, 20).unwrap_or(4),
        bpm: read_f64_at(data, 32).unwrap_or(120.0),
    }
}

pub(super) fn parse_trkp(data: &[u8]) -> VspTrack {
    let name = decode_local_string(&data[0..64.min(data.len())]);
    VspTrack {
        name,
        volume: read_f64_at(data, 64).unwrap_or(1.0),
        muted: read_i32_at(data, 80).unwrap_or(0) != 0,
        solo: read_i32_at(data, 84).unwrap_or(0) != 0,
        selected: read_i32_at(data, 0x58).unwrap_or(0) == 1,
        _inverted: read_i32_at(data, 96).unwrap_or(0) != 0,
    }
}

pub(super) fn parse_itmp(data: &[u8]) -> VspItemBase {
    // Offset 0: variable length string up to the null terminator
    let path_end = data
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(0x108.min(data.len()));
    let audio_path = decode_local_string(&data[0..path_end]);

    VspItemBase {
        audio_path,
        track_index: read_i32_at(data, 0x108).unwrap_or(0),
        selected: read_i32_at(data, 0x104).unwrap_or(0) == 1,
        start_sample: read_f64_at(data, 0x110).unwrap_or(0.0),
    }
}

pub(super) fn parse_itmp_ext(data: &[u8]) -> VspItemExt {
    VspItemExt {
        algo_type: read_i16_at(data, 0x30).unwrap_or(0),
        pitch_points: Vec::new(),
        time_markers: Vec::new(),
    }
}

pub(super) fn parse_ctrp(data: &[u8]) -> VspPitchPoint {
    VspPitchPoint {
        disabled: read_i16_at(data, 18).unwrap_or(0) != 0,
        pitch: read_i16_at(data, 22).unwrap_or(0),
        formant: read_i16_at(data, 24).unwrap_or(0),
        bre: read_i16_at(data, 26).unwrap_or(0),
        dyn_orig: read_f64_at(data, 32).unwrap_or(1.0),
        dyn_edit: read_f64_at(data, 40).unwrap_or(1.0),
        vol: read_f64_at(data, 48).unwrap_or(1.0),
        pan: read_f64_at(data, 56).unwrap_or(0.0),
    }
}

pub(super) fn parse_time_marker(data: &[u8]) -> VspTimeMarker {
    VspTimeMarker {
        original_pos: read_f64_at(data, 0).unwrap_or(0.0),
        new_pos: read_f64_at(data, 8).unwrap_or(0.0),
    }
}
