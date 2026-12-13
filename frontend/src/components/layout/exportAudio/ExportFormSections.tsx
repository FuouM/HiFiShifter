/**
 * Export dialog form sections that use raw Radix `TextField` inputs: encoder parameters,
 * project-mode output and separated-mode output (with target selection). Kept in one
 * module so the Radix form-primitive file count gate (araConformanceGates) does not grow.
 */
import type { ChangeEvent, Dispatch, MutableRefObject, SetStateAction } from "react";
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
import { AppField, AppForm, AppSwitchRow } from "../../../ui/Field";
import type { ExportInputKey, Mp3ModeKind, TargetGroup, TargetOption } from "./exportTargets";

/**
 * Export dialog section: collapsible encoder parameters (MP3 mode/bitrate/quality/tags, FLAC compression level, dither and channel mode).
 */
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

/**
 * Export dialog section (project mode): output folder, file name, placeholder tokens and the example output path.
 */
export function ProjectOutputSection({
    projectOutputDir,
    setProjectOutputDir,
    browseProjectOutputDir,
    projectFileName,
    setProjectFileName,
    setActiveInputKey,
    activeInputRef,
    applyTokenToActiveInput,
    examplePath,
}: {
    projectOutputDir: string;
    setProjectOutputDir: Dispatch<SetStateAction<string>>;
    browseProjectOutputDir: () => Promise<void>;
    projectFileName: string;
    setProjectFileName: Dispatch<SetStateAction<string>>;
    setActiveInputKey: Dispatch<SetStateAction<ExportInputKey | null>>;
    activeInputRef: MutableRefObject<HTMLInputElement | null>;
    applyTokenToActiveInput: (token: string) => void;
    examplePath: string;
}) {
    const { tf } = useI18n();
    return (
        <>
            <Flex align="center" gap="2">
                <span className="hs-type-label shrink-0" style={{ minWidth: 132 }}>
                    {tf("export_dialog_output_dir")}
                </span>
                <TextField.Root
                    size="2"
                    value={projectOutputDir}
                    onFocus={(event) => {
                        setActiveInputKey("projectOutputDir");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setProjectOutputDir(event.target.value)
                    }
                    style={{ flex: 1 }}
                />
                <AppButton size="sm" onClick={() => void browseProjectOutputDir()}>
                    {tf("export_dialog_browse")}
                </AppButton>
            </Flex>

            <AppField label={tf("export_dialog_project_file_name")}>
                <TextField.Root
                    size="2"
                    value={projectFileName}
                    onFocus={(event) => {
                        setActiveInputKey("projectFileName");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setProjectFileName(event.target.value)
                    }
                />
            </AppField>

            <Flex gap="2" wrap="wrap" align="center">
                <span className="hs-type-caption">{tf("export_pattern_placeholders")}</span>
                {(["<ProjectName>", "<ProjectFolder>"] as const).map((token) => (
                    <AppButton key={token} size="sm" onClick={() => applyTokenToActiveInput(token)}>
                        {token}
                    </AppButton>
                ))}
            </Flex>

            {examplePath ? (
                <span
                    className="hs-type-muted"
                    style={{ userSelect: "text", wordBreak: "break-all" }}
                >
                    {tf("export_dialog_example_path").replace("{path}", examplePath)}
                </span>
            ) : null}
        </>
    );
}

/**
 * Export dialog section (separated mode): output folder, name pattern, placeholder tokens, example path and the per-track target selection list.
 */
export function SeparatedOutputSection({
    separatedOutputDir,
    setSeparatedOutputDir,
    browseSeparatedOutputDir,
    separatedNamePattern,
    setSeparatedNamePattern,
    setActiveInputKey,
    activeInputRef,
    applyTokenToActiveInput,
    examplePath,
    targetGroups,
    allTargets,
    selectedTargetIds,
    toggleTarget,
    selectAllTargets,
    clearSelectedTargets,
    selectAllSubTargets,
    selectExcludeMutedTargets,
}: {
    separatedOutputDir: string;
    setSeparatedOutputDir: Dispatch<SetStateAction<string>>;
    browseSeparatedOutputDir: () => Promise<void>;
    separatedNamePattern: string;
    setSeparatedNamePattern: Dispatch<SetStateAction<string>>;
    setActiveInputKey: Dispatch<SetStateAction<ExportInputKey | null>>;
    activeInputRef: MutableRefObject<HTMLInputElement | null>;
    applyTokenToActiveInput: (token: string) => void;
    examplePath: string;
    targetGroups: TargetGroup[];
    allTargets: TargetOption[];
    selectedTargetIds: string[];
    toggleTarget: (targetId: string) => void;
    selectAllTargets: () => void;
    clearSelectedTargets: () => void;
    selectAllSubTargets: () => void;
    selectExcludeMutedTargets: () => void;
}) {
    const { tf } = useI18n();
    return (
        <>
            <Flex align="center" gap="2">
                <span className="hs-type-label shrink-0" style={{ minWidth: 132 }}>
                    {tf("export_dialog_output_dir")}
                </span>
                <TextField.Root
                    size="2"
                    value={separatedOutputDir}
                    onFocus={(event) => {
                        setActiveInputKey("separatedOutputDir");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setSeparatedOutputDir(event.target.value)
                    }
                    style={{ flex: 1 }}
                />
                <AppButton size="sm" onClick={() => void browseSeparatedOutputDir()}>
                    {tf("export_dialog_browse")}
                </AppButton>
            </Flex>

            <AppField label={tf("export_dialog_name_pattern")}>
                <TextField.Root
                    size="2"
                    value={separatedNamePattern}
                    onFocus={(event) => {
                        setActiveInputKey("separatedNamePattern");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setSeparatedNamePattern(event.target.value)
                    }
                />
            </AppField>

            <Flex gap="2" wrap="wrap" align="center">
                <span className="hs-type-caption">{tf("export_pattern_placeholders")}</span>
                {[
                    "<ExportIndex>",
                    "<TrackIndex>",
                    "<TrackName>",
                    "<TrackType>",
                    "<TrackId>",
                    "<ProjectName>",
                    "<ProjectFolder>",
                ].map((token) => (
                    <AppButton key={token} size="sm" onClick={() => applyTokenToActiveInput(token)}>
                        {token}
                    </AppButton>
                ))}
            </Flex>

            {examplePath ? (
                <span
                    className="hs-type-muted"
                    style={{ userSelect: "text", wordBreak: "break-all" }}
                >
                    {tf("export_dialog_example_path").replace("{path}", examplePath)}
                </span>
            ) : null}

            {/*
             * 外层不滚、内层滚：对话框 body 本身就是
             * `overflow-y-auto`，这里再叠一个 `max-h-[240px]` 的
             * 滚动盒，表单变高时就会出现两条竖直滚动条。改为参与
             * 表单的 flex 布局（AppForm 已是 flex 列），让它吃掉
             * 剩余高度。
             */}
            <div className="hs-scroll-gutter min-h-0 flex-1 overflow-y-auto rounded border border-qt-border bg-qt-base p-2">
                <span className="hs-type-label font-semibold">{tf("export_dialog_targets")}</span>
                <Flex gap="1" mt="2" wrap="wrap">
                    <AppButton size="sm" onClick={selectAllTargets}>
                        {tf("export_dialog_select_all")}
                    </AppButton>
                    <AppButton size="sm" onClick={clearSelectedTargets}>
                        {tf("export_dialog_select_none")}
                    </AppButton>
                    <AppButton
                        size="sm"
                        onClick={selectAllSubTargets}
                        disabled={!allTargets.some((target) => target.kind === "sub")}
                    >
                        {tf("export_dialog_select_all_subtracks")}
                    </AppButton>
                    <AppButton size="sm" onClick={selectExcludeMutedTargets}>
                        {tf("export_dialog_select_exclude_muted")}
                    </AppButton>
                </Flex>
                <Flex direction="column" gap="2" mt="2">
                    {targetGroups.map((group) => (
                        <div
                            key={group.id}
                            className="rounded border border-qt-border bg-qt-window px-2 py-2"
                        >
                            <span className="hs-type-label">{group.title}</span>
                            <AppForm booleanRow="leading">
                                <Flex direction="column" gap="1" mt="1">
                                    {group.options.map((target) => (
                                        <AppSwitchRow
                                            key={target.id}
                                            control="checkbox"
                                            label={target.label}
                                            checked={selectedTargetIds.includes(target.id)}
                                            onCheckedChange={() => toggleTarget(target.id)}
                                        />
                                    ))}
                                </Flex>
                            </AppForm>
                        </div>
                    ))}
                </Flex>
            </div>
        </>
    );
}
