// hs-interaction-exempt: 标尺行内的内联控件（尺寸与行高耦合、随标尺滚动重建），已有正确的原生非被动滚轮接线；表单尺寸的原语不适用。
/**
 * Tempo-map change-point edit dialog (BPM, time signature, scale) opened from the tempo
 * ruler row. Form state resets by remounting (the parent changes `key`).
 */
import React, { useCallback, useEffect, useRef, useState } from "react";
import { Flex, Select, TextField } from "@radix-ui/themes";
import { AppCheckbox } from "../../../../ui/Toggle";
import { SCALE_KEYS, SCALE_LABELS } from "../../../../utils/musicalScales";
import { useNonPassiveWheel } from "../../../../utils/useNonPassiveWheel";
import { wheelPolicyAllows } from "../../../../utils/wheelPolicy";
import { canEditTempoMapTempo, capabilityReasonText } from "../../../../services/hostCapabilities";
import type { CustomScalePreset } from "../../../../utils/customScales";
import {
    clampBpm,
    clampDenominator,
    clampNumerator,
    formatTempoBpm,
    normalizeScaleData,
    TEMPO_DENOMINATORS,
} from "../../../../utils/tempoMap";
import type { TempoPoint, TempoMapScaleData } from "../../../../utils/tempoMap";
import { useAppSelector } from "../../../../app/hooks";
import {
    isModifierActive,
    selectKeybinding,
} from "../../../../features/keybindings/keybindingsSlice";
import { applySelectWheelChange } from "../../../../utils/selectWheel";
import { AppDialog } from "../../../../ui/Dialog";
import { AppField, AppForm } from "../../../../ui/Field";

// ────────────────────────────────────────────────────────────────────────────
// 变化点编辑对话框
// ────────────────────────────────────────────────────────────────────────────

interface TempoPointDialogProps {
    open: boolean;
    point: TempoPoint | null;
    isFirst: boolean;
    /** “跟随之前的拍号”选项展示的上一变化点拍号标签。 */
    previousTimeSignatureLabel: string;
    /** “跟随之前的拍号”时字段展示/解除跟随用的上一变化点实际拍号。 */
    previousTimeSignature: { numerator: number; denominator: number };
    /** “跟随之前的音阶”选项展示的上一变化点音阶标签。 */
    previousScaleLabel: string;
    customScalePresets: readonly CustomScalePreset[];
    focus: "tempo" | "timeSignature" | "scale" | null;
    t: (key: string) => string;
    onCancel: () => void;
    onConfirm: (patch: {
        bpm: number;
        timeSignature: { numerator: number; denominator: number } | null;
        scale: TempoMapScaleData | null;
    }) => void;
    onDelete: () => void;
}

export function TempoPointDialog({
    open,
    point,
    isFirst,
    previousTimeSignatureLabel,
    previousTimeSignature,
    previousScaleLabel,
    customScalePresets,
    focus,
    t,
    onCancel,
    onConfirm,
    onDelete,
}: TempoPointDialogProps) {
    // 对话框通过 key 重挂载来复位表单状态（打开新点时由父组件更换 key）。
    const [bpmText, setBpmText] = useState(() => (point ? formatTempoBpm(point.bpm) : "120"));
    /**
     * BPM / 拍号是**宿主权威**（插件里只读）：两者经 VST3 进程上下文读入，
     * 插件不写。音阶字段不受影响 —— 那一轴是 HiFiShifter 自有的。
     */
    const tempoEditable = canEditTempoMapTempo();
    // 【为什么用能力矩阵的文案而不是通用文案】BPM / 拍号在插件里不能改的**具体原因**是
    // 「宿主权威」；通用文案讲的是文件、片段几何、速度、拍号与播放全都归宿主，对这一个
    // 输入框来说太长也太笼统。
    const tempoReadOnlyReason = tempoEditable ? undefined : capabilityReasonText("tempo.bpm");
    // 拍号：跟随之前的拍号时，输入框展示“上一变化点实际生效”的拍号（禁用态）。
    // 初始点即工程基准记录，必须显式携带拍号，不能跟随。
    const [sigFollow, setSigFollow] = useState(() =>
        point ? !isFirst && point.timeSignature == null : false,
    );
    const [numText, setNumText] = useState(() =>
        point ? String(point.timeSignature?.numerator ?? previousTimeSignature.numerator) : "4",
    );
    const [denominator, setDenominator] = useState(
        () => point?.timeSignature?.denominator ?? previousTimeSignature.denominator,
    );
    const [scaleValue, setScaleValue] = useState(() => {
        if (!point?.scale) return "inherit";
        if (point.scale.key) return `key:${point.scale.key}`;
        // 尝试按音级匹配自定义预设；不匹配时保留原始数据。
        const preset = customScalePresets.find(
            (p) =>
                Array.isArray(point.scale?.notes) &&
                p.notes.length === point.scale!.notes!.length &&
                p.notes.every((n, i) => n === point.scale!.notes![i]),
        );
        return preset ? `custom:${preset.id}` : "custom:temp";
    });
    const [customNotes, setCustomNotes] = useState<number[] | null>(
        () => point?.scale?.notes ?? null,
    );
    const [customName, setCustomName] = useState(() => point?.scale?.name ?? "");
    const bpmRef = useRef<HTMLInputElement | null>(null);
    const numRef = useRef<HTMLInputElement | null>(null);

    // 修饰键“精细调整”：滚轮调节 BPM 时步长 0.1，否则 1（与左上角 BPM 控件一致）。
    const paramFineAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramFineAdjust"),
    );

    useEffect(() => {
        if (!open) return undefined;
        const frame = requestAnimationFrame(() => {
            if (focus === "tempo") bpmRef.current?.select();
            else if (focus === "timeSignature") numRef.current?.select();
        });
        // 对话框可能在 rAF 落地前就关闭/卸载：取消它，别对已卸载的输入框 select()。
        return () => cancelAnimationFrame(frame);
    }, [open, focus]);

    // 滚轮调值必须挂非被动原生监听：React root 上的 wheel 监听是 passive 的，
    // 合成事件里的 preventDefault() 是空操作，调值的同时会滚动对话框内容。
    // （应用后移除合成 onWheel，避免同一事件双重调节。）
    useEffect(() => {
        if (!open) return;
        const el = bpmRef.current;
        if (!el) return;
        const listener = (ev: WheelEvent) => {
            // 【归属判据】对话框正文是可滚动的：未聚焦时滚轮应当滚正文（见 wheelPolicy）。
            if (!wheelPolicyAllows(el, "auto")) return;
            ev.preventDefault();
            ev.stopPropagation();
            const direction = ev.deltaY < 0 ? 1 : -1;
            const step = isModifierActive(paramFineAdjustKb, ev) ? 0.1 : 1;
            const current = Number(bpmText);
            const base = Number.isFinite(current) ? current : Number(point?.bpm ?? 120);
            const next = Math.round((base + direction * step) * 1000) / 1000;
            setBpmText(formatTempoBpm(clampBpm(next)));
        };
        el.addEventListener("wheel", listener, { passive: false });
        return () => el.removeEventListener("wheel", listener);
    }, [open, bpmText, point?.bpm, paramFineAdjustKb]);

    useEffect(() => {
        if (!open) return;
        const el = numRef.current;
        if (!el) return;
        const listener = (ev: WheelEvent) => {
            if (!wheelPolicyAllows(el, "auto")) return;
            ev.preventDefault();
            ev.stopPropagation();
            const direction = ev.deltaY < 0 ? 1 : -1;
            const current = Number(numText);
            const base = Number.isFinite(current) && current >= 1 ? Math.round(current) : 4;
            setSigFollow(false);
            setNumText(String(Math.min(32, Math.max(1, base + direction))));
        };
        el.addEventListener("wheel", listener, { passive: false });
        return () => el.removeEventListener("wheel", listener);
    }, [open, numText]);

    const commit = useCallback(() => {
        if (!point) return;
        const bpm = clampBpm(Number(bpmText) || 120);
        let timeSignature: { numerator: number; denominator: number } | null = null;
        if (!sigFollow) {
            timeSignature = {
                numerator: clampNumerator(Number(numText) || 4),
                denominator: clampDenominator(denominator),
            };
        }
        let scale: TempoMapScaleData | null = null;
        if (scaleValue.startsWith("key:")) {
            const key = scaleValue.slice(4);
            if ((SCALE_KEYS as readonly string[]).includes(key)) scale = { key };
        } else if (scaleValue === "custom:temp") {
            scale = normalizeScaleData({ name: customName, notes: customNotes ?? undefined });
        } else if (scaleValue.startsWith("custom:")) {
            const presetId = scaleValue.slice(7);
            const preset = customScalePresets.find((p) => String(p.id) === presetId);
            if (preset) scale = { name: preset.name, notes: [...preset.notes] };
        }
        onConfirm({ bpm, timeSignature, scale });
    }, [
        point,
        bpmText,
        sigFollow,
        numText,
        denominator,
        scaleValue,
        customNotes,
        customName,
        customScalePresets,
        onConfirm,
    ]);

    // 滚轮选项：音阶 = 继承 + 内置键 + 自定义预设；拍号分母 = TEMPO_DENOMINATORS。
    const scaleWheelOptions = [
        "inherit",
        ...SCALE_KEYS.map((k) => `key:${k}`),
        ...customScalePresets.map((p) => `custom:${p.id}`),
    ];

    // 下拉滚轮换项必须挂非被动原生监听：React root 上的 wheel 是 passive 的，
    // applySelectWheelChange 里的 preventDefault() 是空操作，换项会同时滚动
    // 对话框内容（与同对话框 BPM 字段的原生监听同因同解）。
    const attachDenominatorWheel = useNonPassiveWheel<HTMLButtonElement>((event) => {
        const el = event.currentTarget;
        if (!(el instanceof Element) || !wheelPolicyAllows(el, "auto")) return;
        applySelectWheelChange({
            event,
            currentValue: String(denominator),
            options: TEMPO_DENOMINATORS.map((d) => String(d)),
            onChange: (v) => {
                setSigFollow(false);
                setDenominator(Number(v) || 4);
            },
        });
    });
    const attachScaleWheel = useNonPassiveWheel<HTMLButtonElement>((event) => {
        const el = event.currentTarget;
        if (!(el instanceof Element) || !wheelPolicyAllows(el, "auto")) return;
        applySelectWheelChange({
            event,
            currentValue: scaleValue,
            options: scaleWheelOptions,
            onChange: (v) => {
                if (v.startsWith("custom:")) {
                    const presetId = v.slice(7);
                    const preset = customScalePresets.find((p) => String(p.id) === presetId);
                    setCustomNotes(preset ? [...preset.notes] : null);
                    setCustomName(preset?.name ?? "");
                }
                setScaleValue(v);
            },
        });
    });

    if (!point) return null;

    return (
        <AppDialog
            open={open}
            onOpenChange={(next) => !next && onCancel()}
            title={isFirst ? t("tempo_map_dialog_title_initial") : t("tempo_map_dialog_title")}
            size="sm"
            actions={[
                {
                    id: "delete",
                    label: t("tempo_map_delete_point"),
                    intent: "danger",
                    align: "start",
                    disabled: isFirst,
                    autoClose: false,
                    onClick: onDelete,
                },
                {
                    id: "cancel",
                    label: t("cancel"),
                    autoClose: false,
                    onClick: onCancel,
                },
                {
                    id: "ok",
                    label: t("ok"),
                    intent: "primary",
                    autoClose: false,
                    onClick: commit,
                },
            ]}
        >
            <AppForm>
                <AppField label={t("common_bpm")}>
                    <Flex gap="2" align="center" wrap="wrap">
                        <TextField.Root
                            size="1"
                            ref={bpmRef}
                            value={bpmText}
                            disabled={!tempoEditable}
                            data-tooltip={tempoReadOnlyReason}
                            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
                                setBpmText(e.target.value)
                            }
                            onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                                if (e.key === "Enter") commit();
                            }}
                            style={{ width: 90 }}
                        />
                        <span className="hs-type-caption">{t("tempo_map_bpm_range")}</span>
                    </Flex>
                </AppField>
                <AppField label={t("tempo_map_time_signature")}>
                    <Flex gap="2" align="center" wrap="wrap">
                        <TextField.Root
                            size="1"
                            ref={numRef}
                            value={numText}
                            disabled={sigFollow || !tempoEditable}
                            data-tooltip={tempoReadOnlyReason}
                            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                                if (sigFollow || !tempoEditable) return;
                                setNumText(e.target.value);
                            }}
                            onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                                if (e.key === "Enter") commit();
                            }}
                            style={{ width: 48 }}
                        />
                        <span className="hs-type-label">/</span>
                        <Select.Root
                            size="1"
                            value={String(denominator)}
                            disabled={sigFollow || !tempoEditable}
                            onValueChange={(v) => {
                                if (sigFollow || !tempoEditable) return;
                                setDenominator(Number(v) || 4);
                            }}
                        >
                            <Select.Trigger style={{ width: 56 }} ref={attachDenominatorWheel} />
                            <Select.Content>
                                {TEMPO_DENOMINATORS.map((d) => (
                                    <Select.Item key={d} value={String(d)}>
                                        {d}
                                    </Select.Item>
                                ))}
                            </Select.Content>
                        </Select.Root>
                    </Flex>
                </AppField>
                {/* 只读原因必须写出来：否则"改不动"看起来像 bug，而不是宿主权威。 */}
                {!tempoEditable && (
                    <span className="hs-type-caption" style={{ marginTop: -8 }}>
                        {tempoReadOnlyReason}
                    </span>
                )}
                {!isFirst ? (
                    <Flex gap="2" align="center" style={{ marginTop: -8 }} wrap="wrap">
                        <AppCheckbox
                            checked={sigFollow}
                            disabled={isFirst || !tempoEditable}
                            onCheckedChange={(checked) => {
                                if (!tempoEditable) return;
                                setSigFollow(checked === true);
                            }}
                        />
                        <span className="hs-type-caption">
                            {t("tempo_map_ts_inherit")} ({previousTimeSignatureLabel})
                        </span>
                    </Flex>
                ) : null}
                <AppField label={t("tempo_map_scale")}>
                    <Select.Root
                        size="1"
                        value={scaleValue}
                        onValueChange={(v) => {
                            if (v.startsWith("custom:")) {
                                const presetId = v.slice(7);
                                const preset = customScalePresets.find(
                                    (p) => String(p.id) === presetId,
                                );
                                setCustomNotes(preset ? [...preset.notes] : null);
                                setCustomName(preset?.name ?? "");
                            }
                            setScaleValue(v);
                        }}
                    >
                        <Select.Trigger style={{ minWidth: 190 }} ref={attachScaleWheel} />
                        <Select.Content>
                            <Select.Item value="inherit">
                                {t("tempo_map_scale_inherit")} ({previousScaleLabel})
                            </Select.Item>
                            <Select.Group>
                                <Select.Label>{t("scale_builtin_group")}</Select.Label>
                                {SCALE_KEYS.map((key) => (
                                    <Select.Item key={key} value={`key:${key}`}>
                                        {SCALE_LABELS[key]}
                                    </Select.Item>
                                ))}
                            </Select.Group>
                            {customScalePresets.length > 0 ? (
                                <Select.Group>
                                    <Select.Label>{t("scale_custom_group")}</Select.Label>
                                    {customScalePresets.map((preset) => (
                                        <Select.Item key={preset.id} value={`custom:${preset.id}`}>
                                            {preset.name || preset.id}
                                        </Select.Item>
                                    ))}
                                </Select.Group>
                            ) : null}
                        </Select.Content>
                    </Select.Root>
                </AppField>
            </AppForm>
        </AppDialog>
    );
}
