/**
 * Parameter edit-operation dialogs (transpose, set value, average, smooth,
 * quantize) hosted by the menu bar. Opened by `hifi:openEditDialog` events
 * from context menus; each confirm becomes one routed edit op.
 */
import { useEffect, useMemo, useState } from "react";
import { useAppSelector } from "../../../app/hooks";
import { selectPianoRollSelection } from "../../../features/session/interactionSlice";
import { useI18n } from "../../../i18n/I18nProvider";
import { SCALE_LABELS } from "../../../utils/musicalScales";
import {
    AverageDialog,
    MeanQuantizeDialog,
    PanSetValueDialog,
    QuantizeDialog,
    SetPitchDialog,
    SmoothDialog,
    TransposeCentsDialog,
    TransposeDegreesDialog,
} from "../../editDialogs/EditDialogs";
import { isPanParam } from "../pianoRoll/paramPan";
import {
    quantizeDefaultUnit,
    setToDefaultValue,
    tempoMapAffectsProjectScale,
    type MenuBarSession,
} from "./menuModel";

type EditDialogId =
    | "transposeCents"
    | "transposeDegrees"
    | "setPitch"
    | "average"
    | "smooth"
    | "quantize"
    | "meanQuantize";

const EDIT_DIALOG_IDS: readonly string[] = [
    "transposeCents",
    "transposeDegrees",
    "setPitch",
    "average",
    "smooth",
    "quantize",
    "meanQuantize",
] satisfies readonly EditDialogId[];

export interface EditOpDialogsProps {
    s: Pick<
        MenuBarSession,
        | "editParam"
        | "edgeSmoothnessPercent"
        | "project"
        | "pitchSnapToleranceCents"
        | "tempoMap"
        | "projectSec"
    >;
    dispatchEditOp: (op: string, data?: Record<string, unknown>) => void;
}

const resolveScaleToken = (scaleValue: string) =>
    scaleValue === "__project__" ? "__project__" : scaleValue;

export function EditOpDialogs({ s, dispatchEditOp }: EditOpDialogsProps) {
    const { tf, tVars } = useI18n();
    const [openDialogs, setOpenDialogs] = useState<Partial<Record<EditDialogId, boolean>>>({});
    const dialogProps = (id: EditDialogId) => ({
        open: openDialogs[id] ?? false,
        onOpenChange: (open: boolean) => setOpenDialogs((current) => ({ ...current, [id]: open })),
    });

    // Listen for context menu → open dialog requests
    useEffect(() => {
        const handler = (e: Event) => {
            const dialog = (e as CustomEvent).detail?.dialog as string;
            if (EDIT_DIALOG_IDS.includes(dialog)) {
                setOpenDialogs((current) => ({ ...current, [dialog]: true }));
            }
        };
        window.addEventListener("hifi:openEditDialog", handler);
        return () => window.removeEventListener("hifi:openEditDialog", handler);
    }, []);

    const isPitchParam = s.editParam === "pitch";
    const defaultValue = setToDefaultValue(s.editParam);
    const setToValueLabel = isPitchParam ? tf("dlg_midi_note") : tf("dlg_value");
    const quantizeUnit = quantizeDefaultUnit(s.editParam);
    const projectScaleLabel =
        s.project.useCustomScale && s.project.customScale
            ? `${tf("project_scale_prefix")} (${tf("custom_scale_short")})`
            : `${tf("project_scale_prefix")} (${SCALE_LABELS[s.project.baseScale]})`;

    // ── “工程音阶”选项受 Tempo Map 影响的提示 ─────────────────────────
    // 读取参数编辑器当前选区（帧范围）判断是否跨过音阶变化点；
    // 无选区时按整个工程判断（存在音阶变化点即提示）。选区住在 interaction
    // 切片：独立窗口面板发布后，主窗口的 MenuBar 也能读到。
    const pianoRollSelection = useAppSelector(selectPianoRollSelection);
    const tempoMapScaleHint = useMemo(
        () =>
            tempoMapAffectsProjectScale(s, pianoRollSelection)
                ? tf("project_scale_tempo_map_hint")
                : null,
        [s, tf, pianoRollSelection],
    );
    // 标签与括号提示的拼接（含空格/全角括号的语系差异）交给词典模板。
    const projectScaleLabelWithHint = tempoMapScaleHint
        ? tVars("project_scale_label_with_tempo_hint", {
              label: projectScaleLabel,
              hint: tempoMapScaleHint,
          })
        : projectScaleLabel;

    return (
        <>
            <TransposeCentsDialog
                {...dialogProps("transposeCents")}
                defaultSmoothness={s.edgeSmoothnessPercent}
                onConfirm={(cents, edgeSmoothnessPercent) =>
                    dispatchEditOp("transposeCents", { cents, edgeSmoothnessPercent })
                }
            />
            <TransposeDegreesDialog
                {...dialogProps("transposeDegrees")}
                defaultScale={s.project.baseScale}
                defaultUseProjectScale={true}
                projectScaleLabel={projectScaleLabelWithHint}
                defaultSmoothness={s.edgeSmoothnessPercent}
                onConfirm={(degrees, scaleValue, edgeSmoothnessPercent) =>
                    dispatchEditOp("transposeDegrees", {
                        degrees,
                        scale: resolveScaleToken(scaleValue),
                        edgeSmoothnessPercent,
                    })
                }
            />
            {isPanParam(s.editParam) ? (
                <PanSetValueDialog
                    {...dialogProps("setPitch")}
                    defaultValue={defaultValue}
                    defaultSmoothness={s.edgeSmoothnessPercent}
                    onConfirm={(value, edgeSmoothnessPercent) =>
                        dispatchEditOp("setPitch", { value, edgeSmoothnessPercent })
                    }
                />
            ) : (
                <SetPitchDialog
                    {...dialogProps("setPitch")}
                    titleText={isPitchParam ? tf("menu_set_pitch") : tf("menu_set_value")}
                    valueLabelText={setToValueLabel}
                    defaultValue={defaultValue}
                    defaultSmoothness={s.edgeSmoothnessPercent}
                    onConfirm={(value, edgeSmoothnessPercent) =>
                        dispatchEditOp("setPitch", { value, edgeSmoothnessPercent })
                    }
                />
            )}
            <AverageDialog
                {...dialogProps("average")}
                onConfirm={(strength) => {
                    dispatchEditOp("average", { strength });
                }}
            />
            <SmoothDialog
                {...dialogProps("smooth")}
                defaultSmoothness={s.edgeSmoothnessPercent}
                onConfirm={(strength) => dispatchEditOp("smooth", { strength })}
            />
            {(["quantize", "meanQuantize"] as const).map((op) => {
                const Dialog = op === "quantize" ? QuantizeDialog : MeanQuantizeDialog;
                return (
                    <Dialog
                        key={op}
                        {...dialogProps(op)}
                        valueMode={!isPitchParam}
                        defaultQuantizeUnit={quantizeUnit}
                        defaultScale={s.project.baseScale}
                        defaultUseProjectScale={true}
                        projectScaleLabel={projectScaleLabelWithHint}
                        defaultToleranceCents={s.pitchSnapToleranceCents}
                        defaultSmoothness={s.edgeSmoothnessPercent}
                        onConfirm={(
                            unit,
                            scaleValue,
                            toleranceCents,
                            quantizeUnitValue,
                            edgeSmoothnessPercent,
                        ) =>
                            dispatchEditOp(op, {
                                unit,
                                scale: resolveScaleToken(scaleValue),
                                toleranceCents,
                                tolerance: toleranceCents,
                                quantizeUnit: quantizeUnitValue,
                                edgeSmoothnessPercent,
                            })
                        }
                    />
                );
            })}
        </>
    );
}
