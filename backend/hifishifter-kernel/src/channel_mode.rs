//! Take-level channel mode and the single "source conditioning" implementation.
//!
//! Design notes: docs/backend/hifishifter-kernel/channel_mode.md

/// Take-level channel mode. Transported as `i32` (`raw()` / [`TakeChannelMode::from_raw`]);
/// the value is the REAPER `CHANMODE`, so import/export needs no conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TakeChannelMode {
    Normal = 0,
    Swap = 1,
    MonoMix = 2,
    MonoLeft = 3,
    MonoRight = 4,
}

impl TakeChannelMode {
    pub const ALL: [TakeChannelMode; 5] = [
        TakeChannelMode::Normal,
        TakeChannelMode::Swap,
        TakeChannelMode::MonoMix,
        TakeChannelMode::MonoLeft,
        TakeChannelMode::MonoRight,
    ];

    /// Raw i32 from the project file / IPC -> mode; out-of-range or unknown values fall back
    /// to Normal (same "normalize fallback" as fields like `gain`).
    pub fn from_raw(v: i32) -> Self {
        match v {
            1 => TakeChannelMode::Swap,
            2 => TakeChannelMode::MonoMix,
            3 => TakeChannelMode::MonoLeft,
            4 => TakeChannelMode::MonoRight,
            _ => TakeChannelMode::Normal,
        }
    }

    pub fn raw(self) -> i32 {
        self as i32
    }

    pub fn normalize_raw(v: i32) -> i32 {
        TakeChannelMode::from_raw(v).raw()
    }

    /// REAPER `CHANMODE` raw value -> this project's mode (import path only).
    ///
    /// Codes >= 5 are REAPER's mono / stereo-pair choice for multichannel sources; only the
    /// first two channels are consumed here, so they are downgraded:
    /// - `5..=66` = Mono(ch 3..64) (ch = v - 2) -> MonoMix;
    /// - `131..=194` = Mono(ch 65..128) (ch = v - 66) -> MonoMix;
    /// - `67..=130` / `195..=257` = stereo pair (c, c+1): (1,2) maps exactly to Normal, the
    ///   other pairs also fall back to Normal (closest under the first-two-channels policy).
    pub fn from_reaper_chanmode(v: i32) -> Self {
        match v {
            0..=4 => TakeChannelMode::from_raw(v),
            5..=66 => TakeChannelMode::from_mono_channel(v - 2),
            131..=194 => TakeChannelMode::from_mono_channel(v - 66),
            67..=257 => TakeChannelMode::Normal,
            _ => TakeChannelMode::Normal,
        }
    }

    fn from_mono_channel(channel: i32) -> Self {
        match channel {
            1 => TakeChannelMode::MonoLeft,
            2 => TakeChannelMode::MonoRight,
            _ => TakeChannelMode::MonoMix,
        }
    }

    /// This project's raw `channel_mode` -> REAPER `CHANMODE` (export path only). The five
    /// standard modes map one to one; downgraded import values cannot be restored to the
    /// original >= 5 codes (expected).
    pub fn to_reaper_chanmode(v: i32) -> i32 {
        TakeChannelMode::from_raw(v).raw()
    }
}

/// "Effective channel count" for waveform / badge / export inference: 1 when the mode folds
/// to mono, otherwise the source channel count (>2 counts as 2).
pub fn effective_channels(source_channels: u16, mode: TakeChannelMode) -> u16 {
    match mode {
        TakeChannelMode::MonoMix | TakeChannelMode::MonoLeft | TakeChannelMode::MonoRight => 1,
        _ => source_channels.clamp(1, 2),
    }
}

/// Conditions interleaved PCM of any channel count to **fixed stereo interleaved** PCM, per
/// channel mode. The only channel-folding implementation in the project:
/// - mono source: every mode copies to L/R (Swap etc. are no-ops for mono);
/// - stereo / multichannel: Normal keeps the first two channels, Swap exchanges them,
///   MonoLeft/MonoRight copy the corresponding plane, MonoMix takes (ch1+ch2)×0.5.
///
/// Commutes sample by sample with resampling / reversal / loop tiling; callers place it
/// after "resample + reverse" and before "formant / stretch / synthesis".
pub fn condition_take_channels(
    interleaved: &[f32],
    in_channels: u16,
    mode: TakeChannelMode,
) -> Vec<f32> {
    let in_channels = in_channels.max(1) as usize;
    let frames = interleaved.len() / in_channels;
    let mut out = Vec::with_capacity(frames * 2);
    let x = interleaved;

    if in_channels == 1 {
        for &s in x {
            out.push(s);
            out.push(s);
        }
        return out;
    }

    for f in 0..frames {
        let l = x[f * in_channels];
        let r = x[f * in_channels + 1];
        match mode {
            TakeChannelMode::Normal => {
                out.push(l);
                out.push(r);
            }
            TakeChannelMode::Swap => {
                out.push(r);
                out.push(l);
            }
            TakeChannelMode::MonoMix => {
                let v = (l + r) * 0.5;
                out.push(v);
                out.push(v);
            }
            TakeChannelMode::MonoLeft => {
                out.push(l);
                out.push(l);
            }
            TakeChannelMode::MonoRight => {
                out.push(r);
                out.push(r);
            }
        }
    }
    out
}

/// Mode-conditioned **effective mono** signal (for mono consumers such as pitch analysis):
/// - mono source -> original samples;
/// - MonoLeft / MonoRight -> that plane;
/// - MonoMix -> (ch1+ch2)×0.5;
/// - Normal / Swap (stereo) -> (ch1+ch2)×0.5 (Swap's mean equals Normal's).
// Deliberately kept without a production caller: see the docs page.
pub fn effective_mono(interleaved: &[f32], in_channels: u16, mode: TakeChannelMode) -> Vec<f32> {
    let in_channels = in_channels.max(1) as usize;
    let frames = interleaved.len() / in_channels;
    let mut out = Vec::with_capacity(frames);
    let x = interleaved;

    if in_channels == 1 {
        out.extend_from_slice(x);
        return out;
    }

    match mode {
        TakeChannelMode::MonoLeft => {
            for f in 0..frames {
                out.push(x[f * in_channels]);
            }
        }
        TakeChannelMode::MonoRight => {
            for f in 0..frames {
                out.push(x[f * in_channels + 1]);
            }
        }
        _ => {
            for f in 0..frames {
                out.push((x[f * in_channels] + x[f * in_channels + 1]) * 0.5);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
