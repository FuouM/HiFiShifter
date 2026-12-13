/**
 * Loads the persisted export defaults once per dialog opening, unless the user
 * already edited the form while the IPC round trip was in flight.
 */
import { useEffect, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import {
    coreApi,
    type ChannelMode,
    type DitherMode,
    type ExportFormat,
    type FlacBitDepth,
    type Mp3Tags,
    type WavBitDepth,
} from "../../../services/api/core";
import {
    applyExtensionToFileName,
    FLAC_COMPRESSION_RANGE,
    MP3_BITRATES,
    nearestAllowedSampleRate,
} from "../../../utils/exportFormat";
import { isExportFormTouched, type ExportFormSnapshot } from "./exportRequest";
import type { Mp3ModeKind } from "./exportTargets";

type Setter<T> = Dispatch<SetStateAction<T>>;

/** State setters the defaults loader writes. */
export interface ExportDefaultsSetters {
    setProjectOutputDir: Setter<string>;
    setSeparatedOutputDir: Setter<string>;
    setFormat: Setter<ExportFormat>;
    setChannelMode: Setter<ChannelMode>;
    setDither: Setter<DitherMode>;
    setWavBitDepth: Setter<WavBitDepth>;
    setFlacBitDepth: Setter<FlacBitDepth>;
    setFlacLevel: Setter<number>;
    setMp3Mode: Setter<Mp3ModeKind>;
    setMp3Bitrate: Setter<number>;
    setMp3Quality: Setter<number>;
    setMp3Tags: Setter<Mp3Tags>;
    setProjectFileName: Setter<string>;
    setSeparatedNamePattern: Setter<string>;
    setSampleRate: Setter<string>;
    setSampleRateNotice: Setter<string>;
}

export function useExportDefaultsLoader(
    open: boolean,
    formLatestRef: MutableRefObject<ExportFormSnapshot>,
    setters: ExportDefaultsSetters,
    tf: (key: string) => string,
) {
    const {
        setProjectOutputDir,
        setSeparatedOutputDir,
        setFormat,
        setChannelMode,
        setDither,
        setWavBitDepth,
        setFlacBitDepth,
        setFlacLevel,
        setMp3Mode,
        setMp3Bitrate,
        setMp3Quality,
        setMp3Tags,
        setProjectFileName,
        setSeparatedNamePattern,
        setSampleRate,
        setSampleRateNotice,
    } = setters;
    useEffect(() => {
        if (!open) return;
        let disposed = false;

        async function loadDefaults() {
            try {
                const defaults = await coreApi.getExportAudioDefaults();
                if (disposed || !defaults?.ok) return;
                // IPC 往返期间用户已动过表单（任何将被覆盖的字段离开了重置
                // 回退值）→ 保留用户输入，不再用持久化设置覆盖。
                const cur = formLatestRef.current;
                const userTouched = isExportFormTouched(cur);
                if (userTouched) return;
                setProjectOutputDir(defaults.projectOutputDir ?? "");
                setSeparatedOutputDir(defaults.separatedOutputDir ?? "");
                const nextFormat: ExportFormat =
                    defaults.format === "mp3" || defaults.format === "flac"
                        ? defaults.format
                        : "wav";
                setFormat(nextFormat);
                setChannelMode(defaults.encoder?.channelMode === "mono" ? "mono" : "stereo");
                setDither(defaults.encoder?.dither === "tpdf" ? "tpdf" : "none");
                setWavBitDepth(
                    defaults.encoder?.wav?.bitDepth === "i16" ||
                        defaults.encoder?.wav?.bitDepth === "i24"
                        ? defaults.encoder.wav.bitDepth
                        : "f32",
                );
                setFlacBitDepth(defaults.encoder?.flac?.bitDepth === "i16" ? "i16" : "i24");
                setFlacLevel(
                    typeof defaults.encoder?.flac?.compressionLevel === "number"
                        ? defaults.encoder.flac.compressionLevel
                        : FLAC_COMPRESSION_RANGE.default,
                );
                const persistedMode = defaults.encoder?.mp3?.mode;
                if (persistedMode?.mode === "cbr") {
                    setMp3Mode("cbr");
                    // 手改配置可能出现表外码率：钳制到合法档位，否则下拉框
                    // 渲染出空触发器（后端会再吸附，这里保证 UI 一致）。
                    setMp3Bitrate(
                        MP3_BITRATES.includes(
                            persistedMode.bitrateKbps as (typeof MP3_BITRATES)[number],
                        )
                            ? persistedMode.bitrateKbps
                            : 320,
                    );
                } else if (persistedMode?.mode === "vbr") {
                    setMp3Mode("vbr");
                    setMp3Quality(persistedMode.qualityIndex);
                }
                setMp3Tags({
                    title: defaults.encoder?.mp3?.tags?.title ?? "",
                    artist: defaults.encoder?.mp3?.tags?.artist ?? "",
                    album: defaults.encoder?.mp3?.tags?.album ?? "",
                    comment: defaults.encoder?.mp3?.tags?.comment ?? "",
                });
                // 文件名 / 命名模板的旧后缀按持久化格式归一。
                setProjectFileName(
                    applyExtensionToFileName(
                        defaults.projectFileName ?? "<ProjectName>.wav",
                        nextFormat,
                    ),
                );
                setSeparatedNamePattern(
                    applyExtensionToFileName(
                        defaults.separatedFileName ?? "<ExportIndex>_<TrackName>.wav",
                        nextFormat,
                    ),
                );
                const defaultRate = Number(defaults.sampleRate ?? 48000);
                const corrected = nearestAllowedSampleRate(nextFormat, defaultRate);
                if (corrected != null) {
                    setSampleRate(String(corrected));
                    setSampleRateNotice(
                        tf("export_dialog_sample_rate_autocorrected").replace(
                            "{rate}",
                            String(corrected),
                        ),
                    );
                } else {
                    setSampleRate(String(defaultRate));
                    setSampleRateNotice("");
                }
            } catch {
                // 保持回退默认值。
            }
        }

        void loadDefaults();
        return () => {
            disposed = true;
        };
        // eslint-disable-next-line react-hooks/exhaustive-deps -- 与上方打开时重置同理，仅在打开时加载一次持久化设置
    }, [open]);
}
