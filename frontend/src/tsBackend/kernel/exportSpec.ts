/**
 * What an export writes: the output format (`OutputSpec`) as the request and the stored settings
 * give it, the sample rates and the file extension. Port of the encoder part of
 * `commands/synth.rs` and of `with_format_extension` (`encode/mod.rs`).
 */

import { typeDefault } from "../serde/codec.ts";
import type {
    ChannelMode,
    DitherMode,
    ExportSettings,
    Mp3BitrateMode,
    OutputFormat,
    OutputSpec,
    WavBitDepth,
} from "../serde/kernelSchema.gen.ts";
import { rustTrim } from "./appConfig.ts";

const FORMATS: Record<string, OutputFormat> = { wav: "Wav", mp3: "Mp3", flac: "Flac" };
const CHANNEL_MODES: Record<string, ChannelMode> = { stereo: "Stereo", mono: "Mono" };
const DITHER_MODES: Record<string, DitherMode> = { none: "None", tpdf: "Tpdf" };
const DEFAULT_CBR_KBPS = 320;
const DEFAULT_VBR_QUALITY = 2;

/** `MP3_SAMPLE_RATES` (`encode/mod.rs`). */
const MP3_SAMPLE_RATES = [8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000];
const EXPORT_SAMPLE_RATES = [...MP3_SAMPLE_RATES, 88_200, 96_000, 176_400, 192_000];

/** The lowercase name of an output enum value (`as_name`). */
export const outputName = (value: string): string => value.toLowerCase();

/** `from_name`: a stored string, trimmed and in any ASCII case; `undefined` when unknown. */
function named<T>(names: Record<string, T>, value: string | null): T | undefined {
    if (value === null) return undefined;
    const key = rustTrim(value).replace(/[A-Z]/g, (c) => c.toLowerCase());
    return Object.hasOwn(names, key) ? names[key] : undefined;
}

const wavDepth = (bits: number): WavBitDepth => (bits === 16 ? "I16" : bits === 24 ? "I24" : "F32");
const defaultSpec = () => typeDefault("OutputSpec") as OutputSpec;

/** The ranges the encoders take: a stored or sent value may be anything. */
function clampSpec(spec: OutputSpec): OutputSpec {
    const mode: Mp3BitrateMode =
        spec.mp3.mode.variant === "Cbr"
            ? {
                  variant: "Cbr",
                  bitrate_kbps: Math.min(Math.max(spec.mp3.mode.bitrate_kbps, 8), 320),
              }
            : { variant: "Vbr", quality_index: Math.min(spec.mp3.mode.quality_index, 9) };
    return {
        ...spec,
        mp3: { ...spec.mp3, mode },
        flac: { ...spec.flac, compression_level: Math.min(spec.flac.compression_level, 8) },
    };
}

/** `persisted_output_spec`: the stored settings, with the default for what they can't tell. */
export function persistedOutputSpec(s: ExportSettings): OutputSpec {
    const spec = defaultSpec();
    spec.format = named(FORMATS, s.format) ?? spec.format;
    spec.channel_mode = named(CHANNEL_MODES, s.channel_mode) ?? spec.channel_mode;
    spec.dither = named(DITHER_MODES, s.dither) ?? spec.dither;
    spec.wav.bit_depth = wavDepth(s.bit_depth);
    const bitrate = s.mp3_bitrate_kbps ?? DEFAULT_CBR_KBPS;
    const quality = s.mp3_vbr_quality_index ?? DEFAULT_VBR_QUALITY;
    spec.mp3.mode =
        named<Mp3BitrateMode>(
            {
                cbr: { variant: "Cbr", bitrate_kbps: bitrate },
                vbr: { variant: "Vbr", quality_index: quality },
            },
            s.mp3_mode,
        ) ?? spec.mp3.mode;
    if (s.mp3_tags !== null) spec.mp3.tags = { ...s.mp3_tags };
    spec.flac.bit_depth =
        named({ i16: "I16", i24: "I24" } as const, s.flac_bit_depth) ?? spec.flac.bit_depth;
    spec.flac.compression_level = s.flac_compression_level ?? spec.flac.compression_level;
    return clampSpec(spec);
}

/** The format fields of an export request. */
export interface RequestedOutput {
    encoder: OutputSpec | null;
    format: OutputFormat | null;
    bitDepth: number | null;
}

/**
 * `resolve_output_spec`: the full encoder settings of the request, else the stored ones with the
 * requested format, else (the old protocol) WAV with the requested bit depth.
 */
export function resolveOutputSpec(request: RequestedOutput, settings: ExportSettings): OutputSpec {
    const { encoder, format, bitDepth } = request;
    if (encoder !== null) return clampSpec({ ...encoder, format: format ?? encoder.format });
    if (format !== null) return { ...persistedOutputSpec(settings), format };
    const spec = defaultSpec();
    spec.wav.bit_depth = wavDepth(bitDepth ?? 32);
    return spec;
}

/** `apply_output_spec_to_settings`: what a successful export stores. */
export function applyOutputSpecToSettings(settings: ExportSettings, spec: OutputSpec): void {
    settings.format = outputName(spec.format);
    settings.channel_mode = outputName(spec.channel_mode);
    settings.dither = outputName(spec.dither);
    settings.bit_depth = { I16: 16, I24: 24, F32: 32 }[spec.wav.bit_depth];
    const { mode } = spec.mp3;
    settings.mp3_mode = outputName(mode.variant);
    // The other mode's stored value stays.
    if (mode.variant === "Cbr") settings.mp3_bitrate_kbps = mode.bitrate_kbps;
    else settings.mp3_vbr_quality_index = mode.quality_index;
    settings.mp3_tags = { ...spec.mp3.tags };
    settings.flac_bit_depth = outputName(spec.flac.bit_depth);
    settings.flac_compression_level = spec.flac.compression_level;
}

/** `normalize_export_sample_rate`. */
export const normalizeExportSampleRate = (rate: number): number =>
    EXPORT_SAMPLE_RATES.includes(rate) ? rate : 44_100;

/** `normalize_export_bit_depth`. */
export const normalizeExportBitDepth = (bits: number): number =>
    [16, 24, 32].includes(bits) ? bits : 32;

/**
 * `snap_sample_rate_for_format` for a rate from `normalizeExportSampleRate`: halved until MP3
 * has it (96k to 48k). Every such rate gets there.
 */
export function snapSampleRateForFormat(format: OutputFormat, rate: number): number {
    if (format !== "Mp3") return rate;
    let snapped = rate;
    while (snapped > 48_000) snapped /= 2;
    return snapped;
}

/** `with_format_extension`: `.wav`, `.mp3` or `.flac` replaced, any other name completed. */
export function withFormatExtension(fileName: string, format: OutputFormat): string {
    const stem = /^([^]+)\.(?:wav|mp3|flac)$/i.exec(fileName)?.[1] ?? fileName;
    return `${stem}.${outputName(format)}`;
}
