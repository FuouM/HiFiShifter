/**
 * Export dialog section: collapsible encoder parameters (MP3 mode/bitrate/quality/tags,
 * FLAC compression level, dither and channel mode).
 */
import type { ChangeEvent, Dispatch, SetStateAction } from "react";
import { Flex, TextField } from "@radix-ui/themes";
import { useI18n } from "../../../i18n/I18nProvider";
import type {
    ChannelMode,
    DitherMode,
    ExportFormat,
    Mp3Tags,
    WavBitDepth,
} from "../../../services/api/core";
import {
    FLAC_COMPRESSION_RANGE,
    MP3_BITRATES,
    MP3_VBR_AVG_KBPS,
} from "../../../utils/exportFormat";
import { AppButton, AppSelect, AppSlider, AppSliderReadout } from "../../../ui";
import { AppField } from "../../../ui/Field";
import type { Mp3ModeKind } from "./exportTargets";

export function EncoderParamsSection({
    encoderOpen,
    setEncoderOpen,
    format,
    mp3Mode,
    setMp3Mode,
    mp3Bitrate,
    setMp3Bitrate,
    mp3Quality,
    setMp3Quality,
    mp3Tags,
    setMp3Tags,
    flacLevel,
    setFlacLevel,
    wavBitDepth,
    dither,
    setDither,
    channelMode,
    setChannelMode,
}: {
    encoderOpen: boolean;
    setEncoderOpen: Dispatch<SetStateAction<boolean>>;
    format: ExportFormat;
    mp3Mode: Mp3ModeKind;
    setMp3Mode: Dispatch<SetStateAction<Mp3ModeKind>>;
    mp3Bitrate: number;
    setMp3Bitrate: Dispatch<SetStateAction<number>>;
    mp3Quality: number;
    setMp3Quality: Dispatch<SetStateAction<number>>;
    mp3Tags: Mp3Tags;
    setMp3Tags: Dispatch<SetStateAction<Mp3Tags>>;
    flacLevel: number;
    setFlacLevel: Dispatch<SetStateAction<number>>;
    wavBitDepth: WavBitDepth;
    dither: DitherMode;
    setDither: Dispatch<SetStateAction<DitherMode>>;
    channelMode: ChannelMode;
    setChannelMode: Dispatch<SetStateAction<ChannelMode>>;
}) {
    const { tf } = useI18n();
    return (
        <>
            <Flex align="center" gap="2">
                <AppButton size="sm" onClick={() => setEncoderOpen((prev) => !prev)}>
                    {encoderOpen ? "▾" : "▸"} {tf("export_dialog_encoder_params")}
                </AppButton>
            </Flex>

            {encoderOpen && (
                <Flex direction="column" gap="3" pl="1">
                    {format === "mp3" && (
                        <>
                            <AppField label={tf("export_dialog_mp3_mode")}>
                                <AppSelect
                                    value={mp3Mode}
                                    onValueChange={(value) => {
                                        if (value === "cbr" || value === "vbr") {
                                            setMp3Mode(value);
                                        }
                                    }}
                                    options={[
                                        {
                                            value: "vbr",
                                            label: tf("export_dialog_mp3_mode_vbr"),
                                        },
                                        {
                                            value: "cbr",
                                            label: tf("export_dialog_mp3_mode_cbr"),
                                        },
                                    ]}
                                />
                            </AppField>

                            {mp3Mode === "cbr" ? (
                                <AppField label={tf("export_dialog_mp3_bitrate")}>
                                    <AppSelect
                                        value={String(mp3Bitrate)}
                                        onValueChange={(value) => setMp3Bitrate(Number(value))}
                                        options={MP3_BITRATES.map((rate) => ({
                                            value: String(rate),
                                            label: `${rate} kbps`,
                                        }))}
                                    />
                                </AppField>
                            ) : (
                                <AppField label={tf("export_dialog_mp3_quality")}>
                                    <AppSelect
                                        value={String(mp3Quality)}
                                        onValueChange={(value) => setMp3Quality(Number(value))}
                                        options={MP3_VBR_AVG_KBPS.map((avg, index) => ({
                                            value: String(index),
                                            label: `q${index} · ~${avg} kbps`,
                                        }))}
                                    />
                                </AppField>
                            )}

                            <Flex direction="column" gap="2">
                                <span className="hs-type-label">
                                    {tf("export_dialog_mp3_tags")}
                                </span>
                                <div className="grid grid-cols-2 gap-2">
                                    {(
                                        [
                                            ["title", "export_dialog_tag_title"],
                                            ["artist", "export_dialog_tag_artist"],
                                            ["album", "export_dialog_tag_album"],
                                            ["comment", "export_dialog_tag_comment"],
                                        ] as const
                                    ).map(([key, i18nKey]) => (
                                        <label
                                            key={key}
                                            className="flex flex-col gap-1 text-qt-xs text-qt-text"
                                        >
                                            <span className="hs-type-label">{tf(i18nKey)}</span>
                                            <TextField.Root
                                                size="1"
                                                value={mp3Tags[key] ?? ""}
                                                onChange={(event: ChangeEvent<HTMLInputElement>) =>
                                                    setMp3Tags((prev) => ({
                                                        ...prev,
                                                        [key]: event.target.value,
                                                    }))
                                                }
                                            />
                                        </label>
                                    ))}
                                </div>
                            </Flex>
                        </>
                    )}

                    {format === "flac" && (
                        <>
                            <Flex align="center" gap="2">
                                <span className="hs-type-label shrink-0" style={{ minWidth: 132 }}>
                                    {tf("export_dialog_flac_level")}
                                </span>
                                <AppSlider
                                    value={flacLevel}
                                    unit="integer"
                                    min={FLAC_COMPRESSION_RANGE.min}
                                    max={FLAC_COMPRESSION_RANGE.max}
                                    ariaLabel={tf("export_dialog_flac_level")}
                                    onChange={(next) => setFlacLevel(next)}
                                />
                                <AppSliderReadout>{flacLevel}</AppSliderReadout>
                            </Flex>
                            <span className="hs-type-caption">
                                {tf("export_dialog_flac_level_hint")}
                            </span>
                        </>
                    )}

                    {((format === "wav" && (wavBitDepth === "i16" || wavBitDepth === "i24")) ||
                        format === "flac") && (
                        <AppField label={tf("export_dialog_dither")}>
                            <AppSelect
                                value={dither}
                                onValueChange={(value) => {
                                    if (value === "none" || value === "tpdf") {
                                        setDither(value);
                                    }
                                }}
                                options={[
                                    {
                                        value: "none",
                                        label: tf("export_dialog_dither_none"),
                                    },
                                    {
                                        value: "tpdf",
                                        label: tf("export_dialog_dither_tpdf"),
                                    },
                                ]}
                            />
                        </AppField>
                    )}

                    <AppField label={tf("export_dialog_channel_mode")}>
                        <AppSelect
                            value={channelMode}
                            onValueChange={(value) => {
                                if (value === "stereo" || value === "mono") {
                                    setChannelMode(value);
                                }
                            }}
                            options={[
                                {
                                    value: "stereo",
                                    label: tf("export_dialog_channel_stereo"),
                                },
                                {
                                    value: "mono",
                                    label: tf("export_dialog_channel_mono"),
                                },
                            ]}
                        />
                    </AppField>
                </Flex>
            )}
        </>
    );
}
