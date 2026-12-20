//! Host-ABI-independent description of one audio block's timing facts.
//!
//! Design notes: docs/backend/hifishifter-plugin/block_context.md

/// The timing facts of one audio block (no samples).
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockContext {
    /// Sample rate of this block in Hz; 0 means the host gave none (callers fall back to their
    /// own declared rate).
    pub sample_rate: f64,
    /// Position on the project timeline in sample frames.
    pub project_time_samples: i64,
    pub playing: bool,
    pub recording: bool,
    /// Continuous timeline position in sample frames; `None` when the host declared it invalid.
    pub continuous: Option<i64>,
    /// Music timeline position in quarter notes; `None` when declared invalid.
    pub music: Option<f64>,
    /// Project tempo in BPM; `None` when declared invalid or the value is illegal.
    pub tempo: Option<f64>,
    /// Host system time (`systemTime` of VST3 `kSystemTimeValid`). Always `None` on CLAP: its
    /// `steady_time` is a different quantity and would make the diagnostic reading lie.
    pub system_time: Option<i64>,
    /// Time signature (numerator, denominator); `None` when not declared valid. An `Option`
    /// like tempo: "the host said nothing this block" must keep the last valid reading.
    pub time_signature: Option<(i32, i32)>,
    pub cycle_valid: bool,
    pub cycle_active: bool,
    /// Cycle start in quarter notes.
    pub cycle_start_music: f64,
    /// Cycle end in quarter notes.
    pub cycle_end_music: f64,
}

impl From<&BlockContext> for BlockContext {
    fn from(context: &BlockContext) -> Self {
        *context
    }
}

impl From<&crate::audio_abi::ProcessContext> for BlockContext {
    fn from(context: &crate::audio_abi::ProcessContext) -> Self {
        Self::from_vst3(context)
    }
}

impl BlockContext {
    /// Diagnostics: rebuilds the VST3 `state` bit map from the facts (the diagnostic ring's
    /// `state` column keeps its format; the bits are rebuilt only here).
    pub fn state_bits(&self) -> u32 {
        use crate::audio_abi::{
            PROCESS_CONTEXT_CONTINUOUS_VALID, PROCESS_CONTEXT_CYCLE_ACTIVE,
            PROCESS_CONTEXT_CYCLE_VALID, PROCESS_CONTEXT_PLAYING,
            PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID, PROCESS_CONTEXT_RECORDING,
            PROCESS_CONTEXT_SYSTEM_TIME_VALID, PROCESS_CONTEXT_TEMPO_VALID,
            PROCESS_CONTEXT_TIME_SIG_VALID,
        };
        let mut bits = 0;
        if self.playing {
            bits |= PROCESS_CONTEXT_PLAYING;
        }
        if self.recording {
            bits |= PROCESS_CONTEXT_RECORDING;
        }
        if self.continuous.is_some() {
            bits |= PROCESS_CONTEXT_CONTINUOUS_VALID;
        }
        if self.music.is_some() {
            bits |= PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID;
        }
        if self.tempo.is_some() {
            bits |= PROCESS_CONTEXT_TEMPO_VALID;
        }
        if self.system_time.is_some() {
            bits |= PROCESS_CONTEXT_SYSTEM_TIME_VALID;
        }
        if self.time_signature.is_some() {
            bits |= PROCESS_CONTEXT_TIME_SIG_VALID;
        }
        if self.cycle_valid {
            bits |= PROCESS_CONTEXT_CYCLE_VALID;
        }
        if self.cycle_active {
            bits |= PROCESS_CONTEXT_CYCLE_ACTIVE;
        }
        bits
    }

    /// VST3 `ProcessContext` to the neutral description: the only place decoding the `state`
    /// bits by SDK semantics. `pub` because it is the `hifishifter-vst3` shell's only entry;
    /// CLAP builds [`BlockContext`] fields directly.
    pub fn from_vst3(context: &crate::audio_abi::ProcessContext) -> Self {
        use crate::audio_abi::{
            PROCESS_CONTEXT_CONTINUOUS_VALID, PROCESS_CONTEXT_CYCLE_ACTIVE,
            PROCESS_CONTEXT_CYCLE_VALID, PROCESS_CONTEXT_PLAYING,
            PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID, PROCESS_CONTEXT_RECORDING,
            PROCESS_CONTEXT_SYSTEM_TIME_VALID, PROCESS_CONTEXT_TEMPO_VALID,
            PROCESS_CONTEXT_TIME_SIG_VALID,
        };
        let state = context.state;
        let tempo_ok = state & PROCESS_CONTEXT_TEMPO_VALID != 0;
        Self {
            sample_rate: context.sample_rate,
            project_time_samples: context.project_time_samples,
            playing: state & PROCESS_CONTEXT_PLAYING != 0,
            recording: state & PROCESS_CONTEXT_RECORDING != 0,
            continuous: (state & PROCESS_CONTEXT_CONTINUOUS_VALID != 0)
                .then_some(context.continuous_time_samples),
            music: (state & PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID != 0)
                .then_some(context.project_time_music),
            tempo: (tempo_ok && context.tempo.is_finite() && context.tempo > 0.0)
                .then_some(context.tempo),
            system_time: (state & PROCESS_CONTEXT_SYSTEM_TIME_VALID != 0)
                .then_some(context.system_time),
            time_signature: (state & PROCESS_CONTEXT_TIME_SIG_VALID != 0
                && context.time_sig_numerator > 0
                && context.time_sig_denominator > 0)
                .then_some((context.time_sig_numerator, context.time_sig_denominator)),
            cycle_valid: state & PROCESS_CONTEXT_CYCLE_VALID != 0,
            cycle_active: state & PROCESS_CONTEXT_CYCLE_ACTIVE != 0,
            cycle_start_music: context.cycle_start_music,
            cycle_end_music: context.cycle_end_music,
        }
    }
}
