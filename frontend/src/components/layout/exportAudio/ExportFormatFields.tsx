/**
 * Export dialog fields: output format, sample rate (with auto-correction notice) and bit depth.
 */
import type { Dispatch, SetStateAction } from "react";
import { useI18n } from "../../../i18n/I18nProvider";
import type { ExportFormat, FlacBitDepth, WavBitDepth } from "../../../services/api/core";
import { sampleRateOptions } from "../../../utils/exportFormat";
import { AppSegmentedControl, AppSelect } from "../../../ui";
import { AppField } from "../../../ui/Field";

export function ExportFormatFields({
    format,
    handleFormatChange,
    sampleRate,
    setSampleRate,
    sampleRateNotice,
    setSampleRateNotice,
    wavBitDepth,
    setWavBitDepth,
    flacBitDepth,
    setFlacBitDepth,
}: {
    format: ExportFormat;
    handleFormatChange: (next: ExportFormat) => void;
    sampleRate: string;
    setSampleRate: Dispatch<SetStateAction<string>>;
    sampleRateNotice: string;
    setSampleRateNotice: Dispatch<SetStateAction<string>>;
    wavBitDepth: WavBitDepth;
    setWavBitDepth: Dispatch<SetStateAction<WavBitDepth>>;
    flacBitDepth: FlacBitDepth;
    setFlacBitDepth: Dispatch<SetStateAction<FlacBitDepth>>;
}) {
    const { tf } = useI18n();
    return (
        <>
            <AppField label={tf("export_dialog_format")}>
                <AppSegmentedControl
                    size="sm"
                    value={format}
                    options={[
                        { value: "wav", label: "WAV" },
                        { value: "mp3", label: "MP3" },
                        { value: "flac", label: "FLAC" },
                    ]}
                    onChange={(value) => handleFormatChange(value as ExportFormat)}
                    ariaLabel={tf("export_dialog_format")}
                />
            </AppField>

            <AppField label={tf("export_dialog_sample_rate")}>
                <AppSelect
                    value={sampleRate}
                    onValueChange={(value) => {
                        setSampleRate(value);
                        setSampleRateNotice("");
                    }}
                    options={sampleRateOptions(format).map((rate) => ({
                        value: String(rate),
                        label: `${rate} Hz`,
                    }))}
                />
            </AppField>

            {sampleRateNotice ? (
                <span className="hs-type-caption" style={{ color: "var(--qt-warning-text)" }}>
                    {sampleRateNotice}
                </span>
            ) : null}

            {format !== "mp3" ? (
                <AppField label={tf("export_dialog_bit_depth")}>
                    <AppSelect
                        value={format === "wav" ? wavBitDepth : flacBitDepth}
                        onValueChange={(value) => {
                            if (format === "wav") {
                                if (value === "i16" || value === "i24" || value === "f32") {
                                    setWavBitDepth(value);
                                }
                            } else if (value === "i16" || value === "i24") {
                                setFlacBitDepth(value);
                            }
                        }}
                        options={[
                            { value: "i16", label: "16-bit" },
                            { value: "i24", label: "24-bit" },
                            ...(format === "wav" ? [{ value: "f32", label: "32-bit float" }] : []),
                        ]}
                    />
                </AppField>
            ) : (
                <span className="hs-type-caption">{tf("export_dialog_mp3_bit_depth_note")}</span>
            )}
        </>
    );
}
