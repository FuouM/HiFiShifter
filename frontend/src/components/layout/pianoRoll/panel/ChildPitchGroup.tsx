/**
 * Child-track pitch group: a pill with dropdown + an eye, shown only when a child track is selected.
 * Switches between cents-offset and degrees-offset param semantics.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/ChildPitchGroup.md
 */
import { useRef, useState } from "react";
import { setEditParam } from "../../../../features/session/slices/paramEditorPrefsSlice";
import { AppAnchoredMenu, type AppMenuItemSpec } from "../../../../ui/Menu";
import type { PianoRollToolbarModel } from "./usePianoRollPanelModel";
import { ParamToolbarPill } from "./toolbarParts";

/** 本文件用到的模型字段（AST 扫描得出）。 */
type Props = {
    m: Pick<
        PianoRollToolbarModel,
        | "childPitchOffsetCentsParam"
        | "childPitchOffsetDegreesParam"
        | "dispatch"
        | "editParam"
        | "pitchGroupActive"
        | "pitchGroupLabel"
        | "pitchGroupTooltip"
        | "secondaryParamVisible"
        | "selectedIsChildTrack"
        | "t"
        | "toggleSecondaryParam"
    >;
};

export function ChildPitchGroup({ m }: Props) {
    const {
        childPitchOffsetCentsParam,
        childPitchOffsetDegreesParam,
        dispatch,
        editParam,
        pitchGroupActive,
        pitchGroupLabel,
        pitchGroupTooltip,
        secondaryParamVisible,
        selectedIsChildTrack,
        t,
        toggleSecondaryParam,
    } = m;

    const anchorRef = useRef<HTMLButtonElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    const [menuOpen, setMenuOpen] = useState(false);

    /*
     * 三种口径是**互斥**的，因此每一项都是 `menuitemradio`（迁移前是 Radix 的
     * `RadioGroup`）。缺省项「音高」永远在；两个偏移口径只在子轨道存在时才渲染 ——
     * 这一条件现在落在数据上，渲染路径只有一条。
     */
    const pitchItems: AppMenuItemSpec[] = [
        {
            key: "pitch",
            label: t("child_pitch_root_option"),
            radio: true,
            checked: editParam === "pitch",
            onSelect: () => dispatch(setEditParam("pitch")),
        },
        ...(childPitchOffsetCentsParam
            ? [
                  {
                      key: childPitchOffsetCentsParam,
                      label: t("child_pitch_cents_option"),
                      radio: true,
                      checked: editParam === childPitchOffsetCentsParam,
                      onSelect: () => dispatch(setEditParam(childPitchOffsetCentsParam)),
                  },
              ]
            : []),
        ...(childPitchOffsetDegreesParam
            ? [
                  {
                      key: childPitchOffsetDegreesParam,
                      label: t("child_pitch_degrees_option"),
                      radio: true,
                      checked: editParam === childPitchOffsetDegreesParam,
                      onSelect: () => dispatch(setEditParam(childPitchOffsetDegreesParam)),
                  },
              ]
            : []),
    ];

    return (
        <>
            {selectedIsChildTrack &&
            (childPitchOffsetCentsParam || childPitchOffsetDegreesParam) ? (
                <>
                    <ParamToolbarPill
                        label={pitchGroupLabel}
                        labelTooltip={pitchGroupTooltip}
                        active={pitchGroupActive}
                        onSelect={() => dispatch(setEditParam("pitch"))}
                        eyeMode={
                            pitchGroupActive
                                ? "main"
                                : secondaryParamVisible["pitch"]
                                  ? "on"
                                  : "off"
                        }
                        onToggleEye={() => toggleSecondaryParam("pitch")}
                        eyeTooltip={
                            secondaryParamVisible["pitch"]
                                ? t("secondary_overlay_tooltip_visible")
                                : t("secondary_overlay_tooltip_hidden")
                        }
                        eyeLabel={
                            secondaryParamVisible["pitch"]
                                ? t("hide_secondary_param")
                                : t("show_secondary_param")
                        }
                        dropdown={{
                            ref: anchorRef,
                            open: menuOpen,
                            onToggle: () => setMenuOpen((value) => !value),
                            tooltip: pitchGroupTooltip,
                        }}
                    />
                    <AppAnchoredMenu
                        open={menuOpen}
                        anchorRef={anchorRef}
                        menuRef={menuRef}
                        items={pitchItems}
                        onClose={() => setMenuOpen(false)}
                        align="end"
                        ariaLabel={pitchGroupTooltip}
                    />
                </>
            ) : (
                <ParamToolbarPill
                    label={t("param_btn_pitch")}
                    labelTooltip={t("common_pitch")}
                    active={editParam === "pitch"}
                    onSelect={() => dispatch(setEditParam("pitch"))}
                    eyeMode={
                        editParam === "pitch"
                            ? "main"
                            : secondaryParamVisible["pitch"]
                              ? "on"
                              : "off"
                    }
                    onToggleEye={() => toggleSecondaryParam("pitch")}
                    eyeTooltip={
                        secondaryParamVisible["pitch"]
                            ? t("secondary_overlay_tooltip_visible")
                            : t("secondary_overlay_tooltip_hidden")
                    }
                    eyeLabel={
                        secondaryParamVisible["pitch"]
                            ? t("hide_secondary_param")
                            : t("show_secondary_param")
                    }
                />
            )}
        </>
    );
}
