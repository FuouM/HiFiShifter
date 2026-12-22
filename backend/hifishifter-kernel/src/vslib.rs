//! VocalShifter Library (vslib) FFI bindings.
//!
//! vslib v1.56 - by Akkie (ackiesound@hotmail.co.jp)
//! License: free for personal/non-commercial freeware only.
//!
//! Provides pitch analysis, formant shifting, time stretching,
//! breathiness control and waveform synthesis via VocalShifter's
//! proprietary engine or the WORLD vocoder backend.
//!
//! DLL location: third_party/vslib/vslib_x64.dll (Windows x64)

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_double, c_int, c_uint, c_void};

//--------------------------------------------------------------
// Macro constants
//--------------------------------------------------------------
pub const VSLIB_MAX_PATH: usize = 256;
pub const VSLIB_MAX_TRACK: usize = 64;
pub const VSLIB_MAX_ITEM: usize = 1024;

// Error codes
pub const VSERR_NOERR: c_int = 0;
pub const VSERR_PRM: c_int = 1;
pub const VSERR_PRJOPEN: c_int = 2;
pub const VSERR_PRJFORMAT: c_int = 3;
pub const VSERR_WAVEOPEN: c_int = 4;
pub const VSERR_WAVEFORMAT: c_int = 5;
pub const VSERR_FREQ: c_int = 6;
pub const VSERR_MAX: c_int = 7;
pub const VSERR_NOMEM: c_int = 8;

// Synthesis modes
pub const SYNTHMODE_M: c_int = 0; // mono
pub const SYNTHMODE_MF: c_int = 1; // mono + formant compensation
pub const SYNTHMODE_P: c_int = 2; // chord

// Analysis options
pub const ANALYZE_OPTION_SKIP_PIT_ANALYZE: c_uint = 0x00000001;
pub const ANALYZE_OPTION_WORLD: c_uint = 0x00000000; // WORLD analysis engine
pub const ANALYZE_OPTION_VOCAL_SHIFTER: c_uint = 0x00000002; // VocalShifter native engine

//--------------------------------------------------------------
// Handles
//--------------------------------------------------------------
#[repr(C)]
pub struct HVSPRJ__ {
    _unused: c_int,
}
pub type HVSPRJ = *mut HVSPRJ__;

//--------------------------------------------------------------
// Structs
//--------------------------------------------------------------

/// Project info
#[repr(C)]
pub struct VSPRJINFO {
    pub masterVolume: c_double, // master volume multiplier
    pub sampFreq: c_int,        // sample rate [Hz]
}

/// Track info (basic)
#[repr(C)]
pub struct VSTRACKINFO {
    pub volume: c_double,   // volume multiplier
    pub pan: c_double,      // pan (-1.0 ~ 1.0)
    pub invPhaseFlg: c_int, // phase invert flag
    pub soloFlg: c_int,     // solo flag
    pub muteFlg: c_int,     // mute flag
}

/// Track info (extended)
#[repr(C)]
pub struct VSTRACKINFOEX {
    pub name: [c_char; 64],
    pub volume: c_double,
    pub pan: c_double,
    pub reserved1: [c_double; 2],
    pub invPhaseFlg: c_int,
    pub soloFlg: c_int,
    pub muteFlg: c_int,
    pub color: c_int,
    pub morphGroup: c_int,
    pub option: c_uint,
    pub reserved2: [c_int; 10],
}

/// Item info
#[repr(C)]
pub struct VSITEMINFO {
    pub fileName: [c_char; VSLIB_MAX_PATH],
    pub sampFreq: c_int,   // sample rate [Hz]
    pub channel: c_int,    // channel count
    pub sampleOrg: c_int,  // original sample count
    pub sampleEdit: c_int, // edited sample count
    pub ctrlPntPs: c_int,  // control points per second
    pub ctrlPntNum: c_int, // total control points
    pub synthMode: c_int,  // Synthesis modes (R/W)
    pub trackNum: c_int,   // track number (R/W)
    pub offset: c_int,     // offset [sample] (R/W)
}

/// Control point info (extended)
#[repr(C)]
pub struct VSCPINFOEX {
    pub dynOrg: c_double,   // dynamics multiplier before edit (read-only)
    pub dynEdit: c_double,  // dynamics multiplier after edit
    pub volume: c_double,   // volume multiplier
    pub pan: c_double,      // pan (-1.0 ~ 1.0)
    pub spcDyn: c_double,   // spectral dynamics (read-only)
    pub pitAna: c_int,      // analyzed pitch [cent] (read-only)
    pub pitOrg: c_int,      // pitch before edit [cent]
    pub pitEdit: c_int,     // target pitch after edit [cent] (main write field)
    pub formant: c_int,     // formant shift [cent]
    pub pitFlgOrg: c_int,   // voiced flag before edit (read-only)
    pub pitFlgEdit: c_int,  // voiced flag after edit
    pub breathiness: c_int, // breathiness (-10000 ~ 10000)
    pub eq1: c_int,         // EQ1 (-10000 ~ 10000)
    pub eq2: c_int,         // EQ2 (-10000 ~ 10000)
}

/// Control point info (extended v2, with HEQ)
#[repr(C)]
pub struct VSCPINFOEX2 {
    pub dynOrg: c_double,
    pub dynEdit: c_double,
    pub volume: c_double,
    pub pan: c_double,
    pub spcDyn: c_double,
    pub reserved1: c_double,
    pub pitAna: c_int,
    pub pitOrg: c_int,
    pub pitEdit: c_int,
    pub formant: c_int,
    pub pitFlgOrg: c_int,
    pub pitFlgEdit: c_int,
    pub breathiness: c_int,
    pub eq1: c_int,
    pub eq2: c_int,
    pub heq: c_int, // harmonic EQ (-10000 ~ 10000)
    pub reserved2: [c_int; 6],
}

/// ASAnalyzer analysis parameters
#[repr(C)]
pub struct AWDINFO {
    pub wavdatasize: c_int, // data size [samples]
    pub wavsampleps: c_int, // sample rate [Hz]
    pub wavbit: c_int,      // bit depth (8 or 16)
    pub wavchannel: c_int,  // channels (1 or 2)
    pub nnoffset: c_int,    // lowest analyzed pitch [note number]
    pub nnrange: c_int,     // analysis range [semitones]
    pub blockpn: c_int,     // blocks per semitone (1-20)
    pub dynsize: c_int,     // volume detection span [samples]
    pub targetch: c_int,    // target channel
}

pub fn vslib_error_name(code: c_int) -> &'static str {
    match code {
        VSERR_NOERR => "VSERR_NOERR",
        VSERR_PRM => "VSERR_PRM",
        VSERR_PRJOPEN => "VSERR_PRJOPEN",
        VSERR_PRJFORMAT => "VSERR_PRJFORMAT",
        VSERR_WAVEOPEN => "VSERR_WAVEOPEN",
        VSERR_WAVEFORMAT => "VSERR_WAVEFORMAT",
        VSERR_FREQ => "VSERR_FREQ",
        VSERR_MAX => "VSERR_MAX",
        VSERR_NOMEM => "VSERR_NOMEM",
        _ => "VSERR_UNKNOWN",
    }
}

/// Availability probe: calls only `VslibGetVersion`, which needs no project handle. The DLL is
/// linked by the import library at process load (see `#[link(name = "vslib_x64")]` below), so
/// this checks "symbol callable and a valid version returned", not "file exists". `None` means
/// the probe failed (non-positive version).
pub fn probe() -> Option<c_int> {
    let version = unsafe { VslibGetVersion() };
    (version > 0).then_some(version)
}

//--------------------------------------------------------------
// External function declarations (Windows system ABI)
//--------------------------------------------------------------
#[link(name = "vslib_x64")]
extern "system" {
    // Library version
    pub fn VslibGetVersion() -> c_int;

    // Project lifecycle
    pub fn VslibCreateProject(hVsprj: *mut HVSPRJ) -> c_int;
    pub fn VslibOpenProject(hVsprj: *mut HVSPRJ, fileName: *const c_char) -> c_int;
    pub fn VslibSaveProject(hVsprj: HVSPRJ, fileName: *const c_char) -> c_int;
    pub fn VslibDeleteProject(hVsprj: HVSPRJ) -> c_int;
    pub fn VslibGetProjectInfo(hVsprj: HVSPRJ, info: *mut VSPRJINFO) -> c_int;
    pub fn VslibSetProjectInfo(hVsprj: HVSPRJ, info: *mut VSPRJINFO) -> c_int;

    // Track operations
    pub fn VslibGetTrackMaxNum(hVsprj: HVSPRJ, trackMaxNum: *mut c_int) -> c_int;
    pub fn VslibAddTrack(hVsprj: HVSPRJ) -> c_int;
    pub fn VslibDeleteTrack(hVsprj: HVSPRJ, trackNum: c_int) -> c_int;
    pub fn VslibGetTrackInfo(hVsprj: HVSPRJ, trackNum: c_int, info: *mut VSTRACKINFO) -> c_int;
    pub fn VslibSetTrackInfo(hVsprj: HVSPRJ, trackNum: c_int, info: *mut VSTRACKINFO) -> c_int;
    pub fn VslibGetTrackInfoEx(hVsprj: HVSPRJ, trackNum: c_int, info: *mut VSTRACKINFOEX) -> c_int;
    pub fn VslibSetTrackInfoEx(hVsprj: HVSPRJ, trackNum: c_int, info: *mut VSTRACKINFOEX) -> c_int;

    // Item operations
    pub fn VslibGetItemMaxNum(hVsprj: HVSPRJ, itemMaxNum: *mut c_int) -> c_int;
    pub fn VslibAddItem(hVsprj: HVSPRJ, fileName: *const c_char, itemNum: *mut c_int) -> c_int;
    pub fn VslibAddItemEx(
        hVsprj: HVSPRJ,
        fileName: *const c_char,
        itemNum: *mut c_int,
        nnOffset: c_int,
        nnRange: c_int,
        option: c_uint,
    ) -> c_int;
    pub fn VslibDeleteItem(hVsprj: HVSPRJ, itemNum: c_int) -> c_int;
    pub fn VslibGetItemInfo(hVsprj: HVSPRJ, itemNum: c_int, info: *mut VSITEMINFO) -> c_int;
    pub fn VslibSetItemInfo(hVsprj: HVSPRJ, itemNum: c_int, info: *mut VSITEMINFO) -> c_int;

    // Control point read/write
    pub fn VslibGetCtrlPntInfoEx(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        info: *mut VSCPINFOEX,
    ) -> c_int;
    pub fn VslibSetCtrlPntInfoEx(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        info: *mut VSCPINFOEX,
    ) -> c_int;
    pub fn VslibGetCtrlPntInfoEx2(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        info: *mut VSCPINFOEX2,
    ) -> c_int;
    pub fn VslibSetCtrlPntInfoEx2(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        info: *mut VSCPINFOEX2,
    ) -> c_int;

    // EQ
    pub fn VslibGetEQGain(hVsprj: HVSPRJ, itemNum: c_int, eqNum: c_int, gain: *mut c_int) -> c_int;
    pub fn VslibSetEQGain(hVsprj: HVSPRJ, itemNum: c_int, eqNum: c_int, gain: *mut c_int) -> c_int;
    pub fn VslibGetHEQGain(hVsprj: HVSPRJ, itemNum: c_int, gain: *mut c_int) -> c_int;
    pub fn VslibSetHEQGain(hVsprj: HVSPRJ, itemNum: c_int, gain: *mut c_int) -> c_int;

    // Timing control points (time stretch)
    pub fn VslibGetTimeCtrlPntNum(hVsprj: HVSPRJ, itemNum: c_int, num: *mut c_int) -> c_int;
    pub fn VslibGetTimeCtrlPnt(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        time1: *mut c_int,
        time2: *mut c_int,
    ) -> c_int;
    pub fn VslibSetTimeCtrlPnt(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pntNum: c_int,
        time1: c_int,
        time2: c_int,
    ) -> c_int;
    pub fn VslibAddTimeCtrlPnt(hVsprj: HVSPRJ, itemNum: c_int, time1: c_int, time2: c_int)
        -> c_int;
    pub fn VslibDeleteTimeCtrlPnt(hVsprj: HVSPRJ, itemNum: c_int, pntNum: c_int) -> c_int;
    pub fn VslibGetStretchOrgSec(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        time_edt: c_double,
        time_org: *mut c_double,
    ) -> c_int;
    pub fn VslibGetStretchEditSec(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        time_org: c_double,
        time_edt: *mut c_double,
    ) -> c_int;

    // Mix output
    pub fn VslibGetStretchOrgSample(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        time_edt: c_double,
        time_org: *mut c_double,
    ) -> c_int;
    pub fn VslibGetStretchEditSample(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        time_org: c_double,
        time_edt: *mut c_double,
    ) -> c_int;
    pub fn VslibGetMixSample(hVsprj: HVSPRJ, mixSample: *mut c_int) -> c_int;
    pub fn VslibGetMixData(
        hVsprj: HVSPRJ,
        waveData: *mut c_void,
        bit: c_int,
        channel: c_int,
        index: c_int,
        size: c_int,
    ) -> c_int;
    pub fn VslibExportWaveFile(
        hVsprj: HVSPRJ,
        fileName: *const c_char,
        bit: c_int,
        channel: c_int,
    ) -> c_int;

    // Unit conversion
    pub fn VslibCent2Freq(cent: c_int) -> c_double;
    pub fn VslibFreq2Cent(freq: c_double) -> c_int;
    pub fn VslibNoteNum2Freq(noteNum: c_int) -> c_double;
    pub fn VslibFreq2NoteNum(freq: c_double) -> c_int;

    // Batch pitch write
    pub fn VslibSetPitchArray(
        hVsprj: HVSPRJ,
        itemNum: c_int,
        pitData: *mut c_int,
        nPitData: c_int,
        interval: c_double,
    ) -> c_int;
}

//--------------------------------------------------------------
// Safe wrappers
//--------------------------------------------------------------

/// vslib error type
#[derive(Debug)]
pub enum VslibError {
    Code(c_int),
}

impl std::fmt::Display for VslibError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VslibError::Code(c) => write!(f, "vslib error code {c} ({})", vslib_error_name(*c)),
        }
    }
}

impl std::error::Error for VslibError {}

/// Checks a vslib return code; non-zero becomes Err
pub fn check(code: c_int) -> Result<(), VslibError> {
    if code == VSERR_NOERR {
        Ok(())
    } else {
        Err(VslibError::Code(code))
    }
}

/// RAII wrapper: calls VslibDeleteProject automatically
pub struct VsProject(pub HVSPRJ);

impl VsProject {
    pub fn create() -> Result<Self, VslibError> {
        let mut h: HVSPRJ = std::ptr::null_mut();
        check(unsafe { VslibCreateProject(&mut h) })?;
        Ok(VsProject(h))
    }

    pub fn item_info(&self, item_num: c_int) -> Result<VSITEMINFO, VslibError> {
        // SAFETY: VSITEMINFO is a plain C struct; hVsprj is valid while self is alive
        let mut info = unsafe { std::mem::zeroed::<VSITEMINFO>() };
        check(unsafe { VslibGetItemInfo(self.0, item_num, &mut info) })?;
        Ok(info)
    }

    pub fn ctrl_pnt_ex(&self, item_num: c_int, pnt: c_int) -> Result<VSCPINFOEX, VslibError> {
        let mut cp = unsafe { std::mem::zeroed::<VSCPINFOEX>() };
        check(unsafe { VslibGetCtrlPntInfoEx(self.0, item_num, pnt, &mut cp) })?;
        Ok(cp)
    }

    pub fn set_ctrl_pnt_ex(
        &self,
        item_num: c_int,
        pnt: c_int,
        cp: &mut VSCPINFOEX,
    ) -> Result<(), VslibError> {
        check(unsafe { VslibSetCtrlPntInfoEx(self.0, item_num, pnt, cp) })
    }

    pub fn mix_sample(&self) -> Result<c_int, VslibError> {
        let mut n: c_int = 0;
        check(unsafe { VslibGetMixSample(self.0, &mut n) })?;
        Ok(n)
    }

    /// Reads mix PCM (16-bit stereo) into `buf`, whose length must be frames x 2 (interleaved
    /// stereo i16). The size argument is the frame count (`buf.len() / 2`); vslib multiplies by
    /// the channel count internally.
    pub fn mix_data_i16(&self, buf: &mut [i16], index: c_int) -> Result<(), VslibError> {
        check(unsafe {
            VslibGetMixData(
                self.0,
                buf.as_mut_ptr() as *mut c_void,
                16,
                2,
                index,
                (buf.len() / 2) as c_int, // frames = total i16 / channel(2)
            )
        })
    }
}

impl Drop for VsProject {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { VslibDeleteProject(self.0) };
        }
    }
}
