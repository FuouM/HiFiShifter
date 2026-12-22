//! VslibProcessor: native whole-chain processor based on VocalShifter vslib.
//!
//! Compiled only with `feature = "vslib"` (VocalShifter is Windows-only). It does not consume
//! volume / pan / dyn: those are mix-stage parameters (see `renderer::common_params`).
//!
//! Design notes: docs/backend/hifishifter-kernel/renderer/vslib_processor.md

use super::traits::{
    ClipProcessContext, ClipProcessor, ParamDescriptor, ParamKind, ProcessorCapabilities,
    RenderContext, Renderer, RendererCapabilities,
};

// --- VslibRenderer (Renderer trait stub, only for renderer_id = "vslib") ---
//
// `Renderer::render()` is never called on the vslib path (synthesis goes through
// VslibProcessor::process()); the stub makes `get_renderer(VocalShifterVslib).id()` return
// "vslib" so cache keys do not collide with world.

#[cfg(feature = "vslib")]
pub struct VslibRenderer;

#[cfg(feature = "vslib")]
impl Renderer for VslibRenderer {
    fn id(&self) -> &str {
        "vslib"
    }

    fn display_name(&self) -> &str {
        "VocalShifter (vslib)"
    }

    fn kind(&self) -> crate::state::SynthPipelineKind {
        crate::state::SynthPipelineKind::VocalShifterVslib
    }

    fn is_available(&self) -> bool {
        true
    }

    fn render(&self, _ctx: &RenderContext<'_>) -> Result<Vec<f32>, String> {
        // vslib renders through VslibProcessor (ClipProcessor), not this path.
        Err("VslibRenderer::render() 不应被直接调用；请使用 get_processor()".to_string())
    }

    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            supports_realtime: false,
            prefers_prerender: true,
            max_pitch_shift_semitones: 24.0,
        }
    }
}

/// Returns an ASCII-safe temp directory for vslib. The vslib DLL opens files through the ANSI
/// API, so a non-ASCII %TEMP% (e.g. a localised user name) fails with VSERR_WAVEOPEN=4. Order:
/// ASCII %TEMP%; the 8.3 short path from `GetShortPathNameW`; the writable Windows system temp
/// directory; finally the original %TEMP% (vslib may fail).
#[cfg(feature = "vslib")]
fn vslib_temp_dir() -> std::path::PathBuf {
    let t = std::env::temp_dir();
    if t.to_string_lossy().bytes().all(|b| b.is_ascii()) {
        // ASCII %TEMP%: prefer the hifishifter/vslib/ subdirectory
        let unified = t.join("hifishifter").join("vslib");
        if std::fs::create_dir_all(&unified).is_ok() {
            return unified;
        }
        return t;
    }
    // Non-ASCII %TEMP%: try the 8.3 short path (ASCII) from GetShortPathNameW
    if let Some(short) = get_short_path(&t) {
        if short.to_string_lossy().bytes().all(|b| b.is_ascii()) {
            log::warn!(
                "[vslib] %TEMP% is non-ASCII, using 8.3 short path: {}",
                short.display()
            );
            return short;
        }
    }
    // Short path unavailable (8.3 name generation may be disabled): fall back to the system temp
    let win_temp = std::path::PathBuf::from(r"C:\Windows\Temp");
    if win_temp.is_dir() {
        let probe = win_temp.join(".hs_vslib_probe");
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            log::warn!("[vslib] %TEMP% is non-ASCII, using C:\\Windows\\Temp instead");
            return win_temp;
        }
    }
    // Last resort: the original temp path (vslib may report VSERR_WAVEOPEN)
    log::warn!("[vslib] WARNING: temp dir is non-ASCII and C:\\Windows\\Temp is not writable; vslib will likely fail");
    t
}

/// Gets the 8.3 short path via `GetShortPathNameW` (ASCII, safe for the ANSI-API vslib DLL);
/// `None` when 8.3 generation is disabled or the call fails.
#[cfg(feature = "vslib")]
fn get_short_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    extern "system" {
        fn GetShortPathNameW(
            lpszLongPath: *const u16,
            lpszShortPath: *mut u16,
            cchBuffer: u32,
        ) -> u32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), len) };
    if written == 0 || written >= len {
        return None;
    }
    buf.truncate(written as usize);
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
        &buf,
    )))
}

#[cfg(feature = "vslib")]
fn write_temp_wav_mono(pcm: &[f32], sample_rate: u32) -> Result<std::path::PathBuf, String> {
    use hound::{SampleFormat, WavSpec, WavWriter};
    let temp_dir = vslib_temp_dir();
    let uuid = uuid::Uuid::new_v4().to_string().replace('-', "");
    let path = temp_dir.join(format!("hs_vslib_{uuid}.wav"));
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut w = WavWriter::create(&path, spec).map_err(|e| format!("create temp WAV: {e}"))?;
    for &s in pcm {
        w.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .map_err(|e| format!("write WAV sample: {e}"))?;
    }
    w.finalize().map_err(|e| format!("finalize WAV: {e}"))?;
    Ok(path)
}

#[cfg(feature = "vslib")]
struct TempFileGuard(std::path::PathBuf);

#[cfg(feature = "vslib")]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Interpolates `curve` at an absolute time (curve[i] = i * frame_period_ms/1000 s); `None` means
/// empty or missing, so the caller uses the default.
#[cfg(feature = "vslib")]
fn curve_at_abs_sec(curve: Option<&[f32]>, abs_sec: f64, frame_period_ms: f64) -> Option<f32> {
    // Out of range (past the last point) returns None so the vslib control point keeps its
    // default instead of the last value; this is `utils::BeyondEnd::FallToDefault`.
    super::utils::sample_curve_linear_beyond(
        curve.unwrap_or(&[]),
        abs_sec,
        frame_period_ms,
        super::utils::BeyondEnd::FallToDefault,
    )
}

#[cfg(feature = "vslib")]
fn vslib_debug_enabled() -> bool {
    crate::log_policy::probes_enabled()
}

#[cfg(feature = "vslib")]
#[derive(Clone, Copy, Debug, Default)]
struct SampleStats<T> {
    nonzero: usize,
    peak: T,
    first_nonzero: Option<usize>,
}

#[cfg(feature = "vslib")]
fn sample_stats_f32(samples: &[f32]) -> SampleStats<f32> {
    let mut stats: SampleStats<f32> = SampleStats::default();
    for (index, sample) in samples.iter().copied().enumerate() {
        if sample.abs() > 1e-6 {
            stats.nonzero += 1;
            stats.first_nonzero.get_or_insert(index);
        }
        stats.peak = stats.peak.max(sample.abs());
    }
    stats
}

#[cfg(feature = "vslib")]
fn sample_stats_i16(samples: &[i16]) -> SampleStats<i16> {
    let mut stats: SampleStats<i16> = SampleStats::default();
    for (index, sample) in samples.iter().copied().enumerate() {
        if sample != 0 {
            stats.nonzero += 1;
            stats.first_nonzero.get_or_insert(index);
        }
        let abs = sample.saturating_abs();
        if abs > stats.peak {
            stats.peak = abs;
        }
    }
    stats
}

#[cfg(feature = "vslib")]
fn stereo_channel_stats(buf_stereo: &[i16]) -> (SampleStats<i16>, SampleStats<i16>) {
    let mut left = Vec::with_capacity(buf_stereo.len() / 2);
    let mut right = Vec::with_capacity(buf_stereo.len() / 2);
    for frame in buf_stereo.chunks_exact(2) {
        left.push(frame[0]);
        right.push(frame[1]);
    }
    (sample_stats_i16(&left), sample_stats_i16(&right))
}

#[cfg(feature = "vslib")]
fn stereo_i16_to_mono_f32(buf_stereo: &[i16]) -> Vec<f32> {
    let (left_stats, right_stats) = stereo_channel_stats(buf_stereo);
    let use_right_only = left_stats.nonzero == 0 && right_stats.nonzero > 0;
    let use_left_only = right_stats.nonzero == 0 && left_stats.nonzero > 0;

    buf_stereo
        .chunks_exact(2)
        .map(|frame| {
            let left = frame[0] as f32 / 32768.0;
            let right = frame[1] as f32 / 32768.0;
            if use_right_only {
                right
            } else if use_left_only {
                left
            } else {
                (left + right) * 0.5
            }
        })
        .collect()
}

#[cfg(feature = "vslib")]
fn apply_head_declick_ramp(samples: &mut [f32], sample_rate: u32) {
    if samples.is_empty() {
        return;
    }

    // Keep this very short to remove onset discontinuity without audible attack loss.
    let ramp_frames = ((sample_rate as f64) * 0.002).round() as usize;
    let ramp_frames = ramp_frames.clamp(16, 192).min(samples.len());
    if ramp_frames <= 1 {
        return;
    }

    for (i, sample) in samples.iter_mut().take(ramp_frames).enumerate() {
        let k = (i as f32) / (ramp_frames as f32);
        *sample *= k.clamp(0.0, 1.0);
    }
}

/// vslib-only parameters; shared mix parameters (volume / pan / dyn) come from
/// `renderer::common_params` and are applied by the mix stage only. Never write
/// `VSCPINFOEX2.volume/pan` here.
static VSLIB_PARAMS: &[ParamDescriptor] = &[
    // Synthesis mode (button group)
    ParamDescriptor {
        id: "synth_mode",
        display_name: "合成模式",
        group: "合成",
        kind: ParamKind::StaticEnum {
            options: &[
                ("单音", 0),            // SYNTHMODE_M
                ("单音+共振峰补正", 1), // SYNTHMODE_MF (default)
                ("和音", 2),            // SYNTHMODE_P
            ],
            default_value: 1, // SYNTHMODE_MF
        },
    },
    // Formant shift (AutomationCurve)
    ParamDescriptor {
        id: "formant_shift_cents",
        display_name: "共振峰偏移",
        group: "声色",
        kind: ParamKind::AutomationCurve {
            unit: "cents",
            default_value: 0.0,
            min_value: -2400.0,
            max_value: 2400.0,
        },
    },
    // Breathiness (AutomationCurve)
    ParamDescriptor {
        id: "breathiness",
        display_name: "气声",
        group: "声色",
        kind: ParamKind::AutomationCurve {
            unit: "",
            default_value: 0.0,
            min_value: -10000.0,
            max_value: 10000.0,
        },
    },
    // NOTE: eq1 / eq2 / heq are not exposed to users.
    // NOTE: nnOffset / nnRange are fixed by the backend analysis stage and not declared here.
];

/// Native whole-chain vslib processor (only with `feature = "vslib"`).
#[cfg(feature = "vslib")]
pub struct VslibProcessor;

#[cfg(feature = "vslib")]
impl ClipProcessor for VslibProcessor {
    fn id(&self) -> &str {
        "vslib"
    }

    fn display_name(&self) -> &str {
        "VocalShifter (vslib)"
    }

    fn is_available(&self) -> bool {
        // The DLL load state is kept by `crate::vslib`; return true here (process() reports a
        // load failure).
        true
    }

    fn capabilities(&self) -> ProcessorCapabilities {
        ProcessorCapabilities {
            handles_time_stretch: true, // uses Timing control points, no external Signalsmith
            supports_formant: true,
            supports_breathiness: true,
        }
    }

    fn param_descriptors(&self) -> Vec<ParamDescriptor> {
        VSLIB_PARAMS.to_vec()
    }

    fn process(&self, ctx: &ClipProcessContext<'_>) -> Result<Vec<f32>, String> {
        use crate::vslib::{
            check, VsProject, VslibAddItemEx, VslibAddTimeCtrlPnt, VslibGetCtrlPntInfoEx2,
            VslibGetMixData, VslibGetProjectInfo, VslibGetStretchEditSample,
            VslibGetStretchOrgSample, VslibGetTimeCtrlPnt, VslibGetTimeCtrlPntNum, VslibGetVersion,
            VslibSetCtrlPntInfoEx2, VslibSetItemInfo, VslibSetProjectInfo, VslibSetTimeCtrlPnt,
            ANALYZE_OPTION_VOCAL_SHIFTER, SYNTHMODE_MF, VSCPINFOEX2, VSPRJINFO,
        };
        use std::ffi::{c_int, CString};

        if ctx.mono_pcm.is_empty() {
            return Ok(vec![0.0f32; ctx.out_frames]);
        }

        let wav_path = write_temp_wav_mono(ctx.mono_pcm, ctx.sample_rate)?;
        let _guard = TempFileGuard(wav_path.clone());
        let debug = vslib_debug_enabled();

        let input_stats = sample_stats_f32(ctx.mono_pcm);
        let dll_version = unsafe { VslibGetVersion() };
        debug_eprintln!(
            "[vslib] begin clip_id={} sr={} in_frames={} out_frames={} seg_start={:.3}s rate={:.3} frame_period_ms={:.3} pitch_frames={} input_nonzero={} input_peak={:.6} dll_version={} temp_wav={}",
            ctx.clip_id,
            ctx.sample_rate,
            ctx.mono_pcm.len(),
            ctx.out_frames,
            ctx.seg_start_sec,
            ctx.playback_rate,
            ctx.frame_period_ms,
            ctx.pitch_edit.len(),
            input_stats.nonzero,
            input_stats.peak,
            dll_version,
            wav_path.display(),
        );

        // vslib expects a Windows ANSI path (UTF-8 == ANSI for ASCII). A non-ASCII path does not
        // fail CString::new, but vslib may not open the file.
        let path_str = wav_path.to_string_lossy();
        let c_path = CString::new(path_str.as_ref())
            .map_err(|_| "vslib: 临时 WAV 路径含非法字符（null byte）".to_string())?;

        let proj = VsProject::create().map_err(|e| format!("VslibCreateProject: {e}"))?;

        // -- 2b. Set the project sample rate (before VslibAddItemEx, else VSERR_FREQ=6) --
        // The project defaults to sampFreq=0; set it to the WAV rate or analysis fails.
        {
            let mut prj_info = unsafe { std::mem::zeroed::<VSPRJINFO>() };
            check(unsafe { VslibGetProjectInfo(proj.0, &mut prj_info) })
                .map_err(|e| format!("VslibGetProjectInfo: {e}"))?;
            prj_info.sampFreq = ctx.sample_rate as c_int;
            check(unsafe { VslibSetProjectInfo(proj.0, &mut prj_info) })
                .map_err(|e| format!("VslibSetProjectInfo: {e}"))?;
            if debug {
                log::warn!(
                    "[vslib] project_info: master_volume={:.3} samp_freq={}",
                    prj_info.masterVolume,
                    prj_info.sampFreq,
                );
            }
        }

        // nnOffset=36 (C2), nnRange=60 (to C7) covers the whole vocal MIDI range; a start at C3
        // would miss most male fundamentals (down to C2..E2).
        let mut item_num: c_int = 0;
        check(unsafe {
            VslibAddItemEx(
                proj.0,
                c_path.as_ptr(),
                &mut item_num,
                36, // nnOffset = C2 (MIDI 36, ~65 Hz)
                60, // nnRange  = 5 octaves → C2..C7
                ANALYZE_OPTION_VOCAL_SHIFTER,
            )
        })
        .map_err(|e| format!("VslibAddItemEx: {e}"))?;

        let mut info = proj
            .item_info(item_num)
            .map_err(|e| format!("VslibGetItemInfo: {e}"))?;
        let ctrl_pnt_num = info.ctrlPntNum;
        let ctrl_pnt_ps = info.ctrlPntPs;
        let sample_org = info.sampleOrg;

        debug_eprintln!(
            "[vslib] item_info: item_num={} sample_org={} sample_edit={} ctrl_pnt_num={} ctrl_pnt_ps={} synth_mode={} track_num={} offset={} channel={}",
            item_num,
            info.sampleOrg,
            info.sampleEdit,
            info.ctrlPntNum,
            info.ctrlPntPs,
            info.synthMode,
            info.trackNum,
            info.offset,
            info.channel,
        );

        // Sanity check: with no control points VslibGetMixSample would return 0 and synthesis
        // cannot proceed.
        if ctrl_pnt_num <= 0 || ctrl_pnt_ps <= 0 {
            return Err(format!(
                "vslib VocalShifter 分析未产生控制点 \
                 (ctrlPntNum={ctrl_pnt_num}, ctrlPntPs={ctrl_pnt_ps})。\
                 可能原因：音频过短、nnOffset 超出实际音高范围或 WAV 格式不支持"
            ));
        }

        let synth_mode = ctx
            .extra_params
            .get("synth_mode")
            .copied()
            .map(|v| v as c_int)
            .unwrap_or(SYNTHMODE_MF);
        info.synthMode = synth_mode;
        check(unsafe { VslibSetItemInfo(proj.0, item_num, &mut info) })
            .map_err(|e| format!("VslibSetItemInfo: {e}"))?;
        debug_eprintln!(
            "[vslib] synth_mode_applied: item_num={} synth_mode={}",
            item_num,
            synth_mode,
        );

        // -- 6. (VslibSetPitchArray removed) --
        // Do not write pitch in bulk: together with the per-control-point pitEdit writes of step
        // 7 it is a double write that corrupts the DLL's engine state and crashes with an access
        // violation. Only step 7 remains (the approach of the official sample1.c).

        // Do not write cp2.volume / cp2.pan: volume/pan/dyn are mix-stage parameters.
        let has_curves = ctx.extra_curves.values().any(|v| !v.is_empty());
        let has_pitch = !ctx.pitch_edit.is_empty() && ctx.frame_period_ms > 0.0;
        if (has_curves || has_pitch) && ctrl_pnt_num > 0 && ctrl_pnt_ps > 0 {
            let cp_interval_sec = 1.0 / (ctrl_pnt_ps as f64);
            let fp = ctx.frame_period_ms;
            let seg_start = ctx.seg_start_sec;
            let playback_rate = ctx.playback_rate.max(1e-6);

            let formant_c = ctx
                .extra_curves
                .get("formant_shift_cents")
                .map(|v| v.as_slice());
            let breathiness_c = ctx.extra_curves.get("breathiness").map(|v| v.as_slice());
            let sample_points = [0, ctrl_pnt_num / 2, ctrl_pnt_num - 1];

            let mut pitch_applied_count = 0usize;

            for pnt in 0..ctrl_pnt_num {
                // Control points are on the source-audio time axis (vslib stretches itself) while
                // the formant/breathiness curves are indexed by timeline time, so divide by
                // playback_rate first (same as the pitch branch); otherwise curves shift for
                // rate != 1.
                let at_abs = seg_start + (pnt as f64) * cp_interval_sec / playback_rate;
                let mut cp2 = unsafe { std::mem::zeroed::<VSCPINFOEX2>() };
                if check(unsafe { VslibGetCtrlPntInfoEx2(proj.0, item_num, pnt, &mut cp2) })
                    .is_err()
                {
                    continue;
                }

                // Pitch edit: write ctx.pitch_edit (MIDI) into pitEdit in cents (MIDI * 100;
                // pitFlgEdit = 1 = voiced), mapping the control point back to timeline time. Only
                // values > 0 overwrite; otherwise the vslib analysis result is kept.
                if has_pitch {
                    let source_sec = (pnt as f64) * cp_interval_sec;
                    let timeline_sec = seg_start + source_sec / playback_rate;
                    // Same conversion as the assembly side: `pitch_edit` is a project-grid array,
                    // frame k = k*fp.
                    let edit_idx = crate::frame_grid::frame_at_time(timeline_sec, fp);
                    let midi_val = ctx.pitch_edit.get(edit_idx).copied().unwrap_or(0.0);
                    if midi_val > 0.0 {
                        cp2.pitEdit = (midi_val * 100.0).round() as c_int;
                        cp2.pitFlgEdit = 1; // mark as a voiced frame
                        pitch_applied_count += 1;
                    }
                }

                if let Some(v) = curve_at_abs_sec(formant_c, at_abs, fp) {
                    cp2.formant = v.round() as c_int;
                }
                if let Some(v) = curve_at_abs_sec(breathiness_c, at_abs, fp) {
                    cp2.breathiness = v.round() as c_int;
                }

                let _ = check(unsafe { VslibSetCtrlPntInfoEx2(proj.0, item_num, pnt, &mut cp2) });

                if debug && sample_points.contains(&pnt) {
                    log::warn!(
                        "[vslib] ctrl_pnt[{}]: abs={:.3}s pit_edit={} pit_flag={} formant={} breathiness={}",
                        pnt,
                        at_abs,
                        cp2.pitEdit,
                        cp2.pitFlgEdit,
                        cp2.formant,
                        cp2.breathiness,
                    );
                }
            }

            if has_pitch {
                debug_eprintln!(
                    "[vslib] pitch_via_ctrl_pnt: clip_id={} total_ctrl_pnts={} pitch_applied={}",
                    ctx.clip_id,
                    ctrl_pnt_num,
                    pitch_applied_count,
                );
            }
        }

        // -- 8. Timing control points (time stretch) --
        // time1/time2 are samples: time1 = original total, time2 = time1 / playback_rate.
        // rate > 1 compresses (time2 < time1), < 1 stretches.
        // A failure here does not abort: later steps still produce pitch-shifted audio.
        if (ctx.playback_rate - 1.0).abs() > 1e-6 && sample_org > 0 {
            // Write both start and end explicitly: the library may not treat an end-only mapping
            // as valid.
            let stretch_points = [
                (0 as c_int, 0 as c_int),
                (
                    sample_org as c_int,
                    (sample_org as f64 / ctx.playback_rate).round() as c_int,
                ),
            ];
            let (_, end_time2) = stretch_points[1];
            debug_eprintln!(
                "[vslib] time_stretch: clip_id={} sample_org={} end_time1={} end_time2={} rate={:.3}",
                ctx.clip_id, sample_org, sample_org, end_time2, ctx.playback_rate
            );

            let mut stretch_pnt_num: c_int = 0;
            if check(unsafe { VslibGetTimeCtrlPntNum(proj.0, item_num, &mut stretch_pnt_num) })
                .is_ok()
            {
                if stretch_pnt_num >= 1 {
                    let (time1, time2) = stretch_points[0];
                    if let Err(e) =
                        check(unsafe { VslibSetTimeCtrlPnt(proj.0, item_num, 0, time1, time2) })
                    {
                        log_warn_limited!(
                            "[vslib] WARNING: VslibSetTimeCtrlPnt(0, {time1}, {time2}): {e}"
                        );
                    }
                } else {
                    let (time1, time2) = stretch_points[0];
                    if let Err(e) =
                        check(unsafe { VslibAddTimeCtrlPnt(proj.0, item_num, time1, time2) })
                    {
                        log_warn_limited!(
                            "[vslib] WARNING: VslibAddTimeCtrlPnt({time1}, {time2}): {e}"
                        );
                    } else {
                        stretch_pnt_num += 1;
                    }
                }

                if stretch_pnt_num >= 2 {
                    let (time1, time2) = stretch_points[1];
                    let last_index = stretch_pnt_num - 1;
                    if let Err(e) = check(unsafe {
                        VslibSetTimeCtrlPnt(proj.0, item_num, last_index, time1, time2)
                    }) {
                        log_warn_limited!(
                            "[vslib] WARNING: VslibSetTimeCtrlPnt({}, {time1}, {time2}): {e}",
                            last_index
                        );
                    }
                } else {
                    let (time1, time2) = stretch_points[1];
                    if let Err(e) =
                        check(unsafe { VslibAddTimeCtrlPnt(proj.0, item_num, time1, time2) })
                    {
                        log_warn_limited!(
                            "[vslib] WARNING: VslibAddTimeCtrlPnt({time1}, {time2}): {e}"
                        );
                    } else {
                        stretch_pnt_num += 1;
                    }
                }

                let _ = check(unsafe {
                    VslibGetTimeCtrlPntNum(proj.0, item_num, &mut stretch_pnt_num)
                });
                debug_eprintln!(
                    "[vslib] time_stretch_ctrl_points: clip_id={} count={}",
                    ctx.clip_id,
                    stretch_pnt_num
                );
                for pnt in 0..stretch_pnt_num.min(4) {
                    let mut time1: c_int = 0;
                    let mut time2: c_int = 0;
                    if check(unsafe {
                        VslibGetTimeCtrlPnt(proj.0, item_num, pnt, &mut time1, &mut time2)
                    })
                    .is_ok()
                    {
                        debug_eprintln!(
                            "[vslib] time_stretch_ctrl_point[{}]: time1={} time2={}",
                            pnt,
                            time1,
                            time2
                        );
                    }
                }
            }

            let end_time1 = sample_org as f64;
            let end_time2_f64 = end_time2 as f64;
            let mut mapped_edit_sample = 0.0f64;
            if check(unsafe {
                VslibGetStretchEditSample(proj.0, item_num, end_time1, &mut mapped_edit_sample)
            })
            .is_ok()
            {
                debug_eprintln!(
                    "[vslib] stretch_verify_edit: time1={:.3} -> time2={:.3} expected={:.3}",
                    end_time1,
                    mapped_edit_sample,
                    end_time2_f64
                );
            }

            let mut mapped_org_sample = 0.0f64;
            if check(unsafe {
                VslibGetStretchOrgSample(proj.0, item_num, end_time2_f64, &mut mapped_org_sample)
            })
            .is_ok()
            {
                debug_eprintln!(
                    "[vslib] stretch_verify_org: time2={:.3} -> time1={:.3} expected={:.3}",
                    end_time2_f64,
                    mapped_org_sample,
                    end_time1
                );
            }
        }

        // VslibGetMixSample returns frames per channel (same unit as VSITEMINFO.sampleOrg).
        // catch_unwind only catches Rust panics; SEH hard exceptions (access violation) still
        // terminate the process (see the C-level SIGSEGV note in vocoder_ort_session.rs).
        let mix_frames =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| proj.mix_sample()))
                .map_err(|_| {
                    "vslib DLL 在 VslibGetMixSample 中发生内部崩溃 (caught panic)".to_string()
                })?
                .map_err(|e| format!("VslibGetMixSample: {e}"))?;
        if mix_frames <= 0 {
            return Err("VslibGetMixSample returned 0 frames".into());
        }

        // -- 10. Read the mix PCM (stereo 16-bit, as sample1.c) --
        // channel=2 is the only documented output mode. The `size` of VslibGetMixData is frames
        // per channel (same unit as VslibGetMixSample): the buffer holds mix_frames * 2 i16, but
        // pass mix_frames; passing mix_frames * 2 makes vslib write twice the buffer and corrupts
        // the heap.
        let mut buf_stereo = vec![0i16; (mix_frames as usize) * 2];
        // catch_unwind turns Rust panics into an error (SEH hard exceptions excluded, see above).
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check(unsafe {
                VslibGetMixData(
                    proj.0,
                    buf_stereo.as_mut_ptr() as *mut std::ffi::c_void,
                    16,         // bit depth
                    2,          // channel=2 (stereo, as sample1.c)
                    0,          // start (frame index)
                    mix_frames, // size = frames per channel; vslib multiplies by channel
                )
            })
        }))
        .map_err(|_| "vslib DLL 在 VslibGetMixData 中发生内部崩溃 (caught panic)".to_string())?
        .map_err(|e| format!("VslibGetMixData(stereo): {e}"))?;

        let (left_stats, right_stats) = stereo_channel_stats(&buf_stereo);
        debug_eprintln!(
            "[vslib] mix_data: mix_frames={} buf_i16={} left_nonzero={} left_peak={} left_first_nonzero={:?} right_nonzero={} right_peak={} right_first_nonzero={:?}",
            mix_frames,
            buf_stereo.len(),
            left_stats.nonzero,
            left_stats.peak,
            left_stats.first_nonzero,
            right_stats.nonzero,
            right_stats.peak,
            right_stats.first_nonzero,
        );
        if left_stats.nonzero == 0 && right_stats.nonzero > 0 {
            log_warn_limited!(
                "[vslib] WARNING: left channel is silent while right channel has audio; downmix will use right channel"
            );
        } else if right_stats.nonzero == 0 && left_stats.nonzero > 0 {
            log_warn_limited!(
                "[vslib] WARNING: right channel is silent while left channel has audio"
            );
        } else if left_stats.nonzero == 0 && right_stats.nonzero == 0 {
            log_warn_limited!(
                "[vslib] WARNING: mix output is fully silent despite successful VslibGetMixData"
            );
        }

        let mut out = stereo_i16_to_mono_f32(&buf_stereo);
        match out.len().cmp(&ctx.out_frames) {
            std::cmp::Ordering::Greater => out.truncate(ctx.out_frames),
            std::cmp::Ordering::Less => out.resize(ctx.out_frames, 0.0),
            std::cmp::Ordering::Equal => {}
        }

        // vslib may start with a hard non-zero onset; a short head ramp prevents clip-start clicks.
        apply_head_declick_ramp(&mut out, ctx.sample_rate);

        let out_stats = sample_stats_f32(&out);
        debug_eprintln!(
            "[vslib] mono_out: frames={} nonzero={} peak={:.6} first_nonzero={:?}",
            out.len(),
            out_stats.nonzero,
            out_stats.peak,
            out_stats.first_nonzero,
        );

        Ok(out)
    }
}

/// Static slice of the vslib parameter descriptors (for the frontend UI; no DLL needed).
pub fn vslib_param_descriptors() -> &'static [ParamDescriptor] {
    VSLIB_PARAMS
}

#[cfg(all(test, feature = "vslib"))]
mod tests {
    #[test]
    fn curve_at_abs_sec_beyond_end_returns_none() {
        // Regression: past the last point must return None (the control point keeps its default),
        // not clamp to the last element, which would pollute the audio to the clip end.
        let curve = vec![0.0f32, 0.0, 0.0, 359.15]; // last point 359.15 @ idx 3
        let fp = 5.0;
        let at_last = super::curve_at_abs_sec(Some(&curve), 3.0 * fp / 1000.0, fp);
        assert_eq!(at_last, Some(359.15f32));
        let hold = super::curve_at_abs_sec(Some(&curve), 3.5 * fp / 1000.0, fp);
        assert_eq!(hold, Some(359.15f32));
        assert_eq!(
            super::curve_at_abs_sec(Some(&curve), 4.5 * fp / 1000.0, fp),
            None
        );
        assert_eq!(super::curve_at_abs_sec(Some(&curve), 100.0, fp), None);
        assert_eq!(super::curve_at_abs_sec(Some(&[]), 1.0, fp), None);
        assert_eq!(super::curve_at_abs_sec(None, 1.0, fp), None);
    }

    #[test]
    fn curve_at_abs_sec_interpolates_within_range() {
        let curve = vec![0.0f32, 100.0, 200.0];
        let fp = 5.0;
        let mid = super::curve_at_abs_sec(Some(&curve), 0.5 * fp / 1000.0, fp);
        assert!((mid.unwrap() - 50.0).abs() < 1e-4);
        let neg = super::curve_at_abs_sec(Some(&curve), -2.0, fp);
        assert_eq!(neg, Some(0.0f32));
    }
}
