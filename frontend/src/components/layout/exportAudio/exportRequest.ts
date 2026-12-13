/**
 * Plain export-request logic for the export audio dialog: encoder spec and request
 * assembly, the "user already edited the form" check and backend error mapping.
 */
import type {
    AdvancedExportRequest,
    ChannelMode,
    DitherMode,
    ExportEncoderSpec,
    ExportFormat,
    FlacBitDepth,
    Mp3Tags,
    WavBitDepth,
} from "../../../services/api/core";
import { FLAC_COMPRESSION_RANGE } from "../../../utils/exportFormat";
import type { ExportMode, ExportRangeKind, Mp3ModeKind, TargetOption } from "./exportTargets";

/** Encoder-related form fields (the inputs of {@link composeEncoderSpec}). */
export interface EncoderFormState {
    format: ExportFormat;
    channelMode: ChannelMode;
    dither: DitherMode;
    wavBitDepth: WavBitDepth;
    flacBitDepth: FlacBitDepth;
    flacLevel: number;
    mp3Mode: Mp3ModeKind;
    mp3Bitrate: number;
    mp3Quality: number;
    mp3Tags: Mp3Tags;
}

/** 组装完整编码参数包（与后端 crate::encode::OutputSpec 对应）。 */
export function composeEncoderSpec({
    format,
    channelMode,
    dither,
    wavBitDepth,
    flacBitDepth,
    flacLevel,
    mp3Mode,
    mp3Bitrate,
    mp3Quality,
    mp3Tags,
}: EncoderFormState): ExportEncoderSpec {
    return {
        format,
        channelMode,
        dither,
        wav: { bitDepth: wavBitDepth },
        mp3: {
            mode:
                mp3Mode === "cbr"
                    ? { mode: "cbr", bitrateKbps: mp3Bitrate }
                    : { mode: "vbr", qualityIndex: mp3Quality },
            tags: {
                title: mp3Tags.title?.trim() ? mp3Tags.title : null,
                artist: mp3Tags.artist?.trim() ? mp3Tags.artist : null,
                album: mp3Tags.album?.trim() ? mp3Tags.album : null,
                comment: mp3Tags.comment?.trim() ? mp3Tags.comment : null,
            },
        },
        flac: { bitDepth: flacBitDepth, compressionLevel: flacLevel },
    };
}

/** Form fields read by {@link composeExportRequest}. */
export interface ExportRequestFormState {
    rangeKind: ExportRangeKind;
    customStartSec: number;
    customEndSec: number;
    sampleRate: string;
    mode: ExportMode;
    projectOutputDir: string;
    projectFileName: string;
    separatedOutputDir: string;
    separatedNamePattern: string;
    selectedTargetIds: string[];
    allTargets: TargetOption[];
    format: ExportFormat;
    buildEncoderSpec: () => ExportEncoderSpec;
}

/** 组装导出请求（同时用于冲突预检与「导出路径示例」预览）。 */
export function composeExportRequest({
    rangeKind,
    customStartSec,
    customEndSec,
    sampleRate,
    mode,
    projectOutputDir,
    projectFileName,
    separatedOutputDir,
    separatedNamePattern,
    selectedTargetIds,
    allTargets,
    format,
    buildEncoderSpec,
}: ExportRequestFormState): AdvancedExportRequest | null {
    const range =
        rangeKind === "all"
            ? { kind: "all" as const }
            : (() => {
                  const startSec = Number(customStartSec);
                  const endSec = Number(customEndSec);
                  if (
                      !Number.isFinite(startSec) ||
                      !Number.isFinite(endSec) ||
                      endSec <= startSec
                  ) {
                      return null;
                  }
                  return {
                      kind: "custom" as const,
                      startSec: Math.max(0, startSec),
                      endSec: Math.max(0, endSec),
                  };
              })();
    if (!range) return null;

    const resolvedSampleRate = Number(sampleRate);
    if (!Number.isFinite(resolvedSampleRate) || resolvedSampleRate <= 0) return null;

    const encoder = buildEncoderSpec();

    if (mode === "project") {
        const outputDir = projectOutputDir.trim();
        const fileName = projectFileName.trim();
        if (!outputDir || !fileName) return null;
        return {
            mode: "project",
            range,
            projectOutputDir: outputDir,
            projectFileName: fileName,
            sampleRate: Math.round(resolvedSampleRate),
            format,
            encoder,
        };
    }

    const outputDir = separatedOutputDir.trim();
    if (!outputDir) return null;
    const selectedTargets = allTargets
        .filter((target) => selectedTargetIds.includes(target.id))
        .map((target) => ({
            kind: target.kind,
            trackId: target.trackId,
        }));
    if (selectedTargets.length === 0) return null;
    return {
        mode: "separated",
        range,
        separatedOutputDir: outputDir,
        separatedNamePattern: separatedNamePattern.trim() || "<ExportIndex>_<TrackName>.wav",
        separatedTargets: selectedTargets,
        sampleRate: Math.round(resolvedSampleRate),
        format,
        encoder,
    };
}

/** Latest form values; the dialog keeps them in a ref for late async callbacks. */
export interface ExportFormSnapshot {
    format: ExportFormat;
    channelMode: "mono" | "stereo";
    dither: "tpdf" | "none";
    wavBitDepth: "i16" | "i24" | "f32";
    flacBitDepth: "i16" | "i24";
    flacLevel: number;
    mp3Mode: "cbr" | "vbr";
    mp3Bitrate: number;
    mp3Quality: number;
    mp3Tags: Mp3Tags;
    projectOutputDir: string;
    projectFileName: string;
    separatedOutputDir: string;
    separatedNamePattern: string;
}

/**
 * Whether the user changed any field that persisted defaults would overwrite
 * (every field has left its reset fallback value).
 */
export function isExportFormTouched(cur: ExportFormSnapshot): boolean {
    return (
        cur.format !== "wav" ||
        cur.channelMode !== "stereo" ||
        cur.dither !== "none" ||
        cur.wavBitDepth !== "f32" ||
        cur.flacBitDepth !== "i24" ||
        cur.flacLevel !== FLAC_COMPRESSION_RANGE.default ||
        cur.mp3Mode !== "vbr" ||
        cur.mp3Bitrate !== 320 ||
        cur.mp3Quality !== 2 ||
        Object.keys(cur.mp3Tags ?? {}).length > 0 ||
        cur.projectOutputDir !== "" ||
        cur.projectFileName !== "<ProjectName>.wav" ||
        cur.separatedOutputDir !== "" ||
        cur.separatedNamePattern !== "<ExportIndex>_<TrackName>.wav"
    );
}

export function exportErrorMessage(error: unknown, tf: (key: string) => string): string {
    const code = String(error ?? "").trim();
    if (code === "export_cancelled") {
        return "";
    }
    if (code === "export_invalid_time_format") {
        return tf("export_dialog_error_invalid_time_format");
    }
    if (code === "mp3_unsupported_sample_rate") {
        return tf("export_dialog_error_mp3_unsupported_sample_rate");
    }
    return code || tf("status_export_failed");
}
