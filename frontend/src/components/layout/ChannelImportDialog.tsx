/*
 * Import channel policy settings dialog (draft-edited, saved on "Save").
 * Design notes: docs/frontend/components/layout/ChannelImportDialog.md
 */

import { useEffect, useRef, useState } from "react";
import { Flex, Separator } from "@radix-ui/themes";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { useI18n } from "../../i18n/I18nProvider";
import {
    TOLERANCE_PERCENT_MAX,
    normalizeChannelImportPolicy,
    percentToTolerance,
    toleranceToPercent,
    type ChannelImportMode,
    type ChannelImportPolicy,
} from "../../services/api/settings";
import { persistUiSettings } from "../../features/session/thunks/runtimeThunks";
import { setChannelImportPolicy } from "../../features/session/slices/appPrefsSlice";
import { AppNumberField, AppSelect } from "../../ui";
import { AppDialog } from "../../ui/Dialog";
import { AppField, AppForm } from "../../ui/Field";
import { selectChannelImportPolicy } from "../../features/session/selectors/editorPrefs";

interface ChannelImportDialogProps {
    open: boolean;
    onOpenChange: (open: boolean) => void;
}

const MODE_OPTIONS: ReadonlyArray<{ value: ChannelImportMode; labelKey: string }> = [
    { value: "smart", labelKey: "clip_channel_import_mode_smart" },
    { value: "alwaysMono", labelKey: "clip_channel_import_mode_always_mono" },
    { value: "off", labelKey: "clip_channel_import_mode_off" },
];

/** 转换目标模式（仅"智能/全部"生效）。 */
const TARGET_MODE_OPTIONS: ReadonlyArray<{ value: string; labelKey: string }> = [
    { value: "2", labelKey: "clip_channel_mode_mono_mix" },
    { value: "3", labelKey: "clip_channel_mode_mono_left" },
    { value: "4", labelKey: "clip_channel_mode_mono_right" },
];

export function ChannelImportDialog({ open, onOpenChange }: ChannelImportDialogProps) {
    const dispatch = useAppDispatch();
    const { tf } = useI18n();
    const saved = useAppSelector(selectChannelImportPolicy);

    const [draft, setDraft] = useState<ChannelImportPolicy>(saved);
    const [saving, setSaving] = useState(false);
    const [notice, setNotice] = useState("");
    const [errorText, setErrorText] = useState("");

    // 草稿只在"打开"这一时机初始化一次：保存后 Redux 中的设置会更新，若把
    // `saved` 放进依赖，effect 会立刻重跑并把"设置已保存"的提示清掉。
    const savedRef = useRef(saved);
    savedRef.current = saved;
    useEffect(() => {
        if (!open) {
            setNotice("");
            return;
        }
        setDraft({ ...savedRef.current });
        setNotice("");
        setErrorText("");
    }, [open]);

    function patch(partial: Partial<ChannelImportPolicy>) {
        setDraft((prev) => ({ ...prev, ...partial }));
    }

    async function handleSave() {
        setErrorText("");
        setSaving(true);
        try {
            const normalized = normalizeChannelImportPolicy(draft);
            dispatch(setChannelImportPolicy(normalized));
            await dispatch(persistUiSettings());
            setDraft(normalized);
            setNotice(tf("render_cache_settings_saved"));
        } catch {
            setErrorText(tf("render_cache_settings_save_failed"));
        } finally {
            setSaving(false);
        }
    }

    // "智能转换"才需要采样参数；"全部转换"只用到目标模式；"不自动转换"都不需要。
    const isSmart = draft.mode === "smart";
    const isOff = draft.mode === "off";

    return (
        <AppDialog
            open={open}
            onOpenChange={onOpenChange}
            title={tf("clip_channel_import_dialog_title")}
            description={tf("clip_channel_import_dialog_desc")}
            size="md"
            actions={[
                { id: "cancel", label: tf("cancel"), onClick: () => onOpenChange(false) },
                {
                    id: "save",
                    label: tf("clip_channel_import_save"),
                    intent: "primary",
                    disabled: saving,
                    onClick: handleSave,
                },
            ]}
        >
            <AppForm>
                <Separator size="4" />

                {/* ── 总策略 ─────────────────────────────────────────── */}
                <AppField
                    label={tf("clip_channel_import_mode")}
                    hint={
                        isOff
                            ? tf("clip_channel_import_mode_off_hint")
                            : tf("clip_channel_import_mode_hint")
                    }
                >
                    <AppSelect
                        value={draft.mode}
                        onValueChange={(value) => patch({ mode: value as ChannelImportMode })}
                        options={MODE_OPTIONS.map((option) => ({
                            value: option.value,
                            label: tf(option.labelKey),
                        }))}
                    />
                </AppField>

                {/* ── 目标模式 ───────────────────────────────────────── */}
                {!isOff && (
                    <AppField label={tf("clip_channel_import_target_mode")}>
                        <AppSelect
                            value={String(draft.monoTargetMode)}
                            onValueChange={(value) => patch({ monoTargetMode: Number(value) })}
                            options={TARGET_MODE_OPTIONS.map((option) => ({
                                value: option.value,
                                label: tf(option.labelKey),
                            }))}
                        />
                    </AppField>
                )}

                {/* ── 采样参数（仅智能模式）──────────────────────────── */}
                {isSmart && (
                    <>
                        <Separator size="4" />
                        <span className="hs-type-label font-medium">
                            {tf("clip_channel_import_advanced")}
                        </span>

                        <AppField
                            label={tf("clip_channel_import_tolerance")}
                            hint={tf("clip_channel_import_tolerance_hint")}
                        >
                            <Flex align="center" gap="2" wrap="wrap">
                                <AppNumberField
                                    value={toleranceToPercent(draft.tolerance)}
                                    unit="percentFine"
                                    min={0}
                                    max={TOLERANCE_PERCENT_MAX}
                                    width={120}
                                    suffix="%"
                                    ariaLabel={tf("clip_channel_import_tolerance")}
                                    onCommit={(next) =>
                                        patch({ tolerance: percentToTolerance(next) })
                                    }
                                />
                            </Flex>
                        </AppField>

                        <AppField
                            label={tf("clip_channel_import_window_sec")}
                            hint={tf("clip_channel_import_window_hint")}
                        >
                            <AppNumberField
                                value={draft.windowSec}
                                unit="seconds"
                                min={0.05}
                                max={5}
                                width={120}
                                ariaLabel={tf("clip_channel_import_window_sec")}
                                onCommit={(next) => patch({ windowSec: next })}
                            />
                        </AppField>

                        <AppField label={tf("clip_channel_import_window_count")}>
                            <AppNumberField
                                value={draft.windowCount}
                                unit="integer"
                                min={0}
                                max={256}
                                width={120}
                                ariaLabel={tf("clip_channel_import_window_count")}
                                onCommit={(next) => patch({ windowCount: next })}
                            />
                        </AppField>
                    </>
                )}

                {notice && (
                    <span className="hs-type-label" style={{ color: "var(--qt-success-text)" }}>
                        {notice}
                    </span>
                )}
                {errorText && (
                    <span className="hs-type-label" style={{ color: "var(--qt-danger-text)" }}>
                        {errorText}
                    </span>
                )}
            </AppForm>
        </AppDialog>
    );
}
