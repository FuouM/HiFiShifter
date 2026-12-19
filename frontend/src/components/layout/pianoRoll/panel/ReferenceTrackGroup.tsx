/**
 * Reference-track group dropdown + "Import MIDI", shown only when the current parameter is pitch.
 * Menu content is data; the dots go in the item `icon` column.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/ReferenceTrackGroup.md
 */
import React, { useRef, useState } from "react";
import { ChevronDownIcon } from "@radix-ui/react-icons";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import { toggleVisibleReferenceRootTrackId } from "../../../../features/session/sessionActions";
import { AppButton } from "../../../../ui";
import { AppAnchoredMenu, type AppMenuItemSpec } from "../../../../ui/Menu";
import { buildReferencePitchStrokeColor } from "../referenceRootTracks";
import { buildReferenceRootTrackTriggerElement } from "../referenceRootTrackTrigger";
import type { PianoRollToolbarModel } from "./usePianoRollPanelModel";
import { ToolbarSlot } from "../../shared/ToolbarSlot";

/** 本文件用到的模型字段（AST 扫描得出）。 */
type Props = {
    m: Pick<
        PianoRollToolbarModel,
        | "dispatch"
        | "editParam"
        | "handleOpenMidiDialog"
        | "pitchEnabled"
        | "pitchHardDisableReason"
        | "referenceRootTrackOptions"
        | "rootTrack"
        | "setHoveredReferenceRootTrackId"
        | "t"
        | "tf"
        | "toolbarTier"
        | "updateVisibleReferenceRootTrackIds"
        | "visibleReferenceRootTrackIds"
    >;
};

export function ReferenceTrackGroup({ m }: Props) {
    const {
        dispatch,
        editParam,
        handleOpenMidiDialog,
        pitchEnabled,
        pitchHardDisableReason,
        referenceRootTrackOptions,
        rootTrack,
        setHoveredReferenceRootTrackId,
        t,
        tf,
        toolbarTier,
        updateVisibleReferenceRootTrackIds,
        visibleReferenceRootTrackIds,
    } = m;

    const anchorRef = useRef<HTMLButtonElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    const [open, setOpen] = useState(false);

    const items: AppMenuItemSpec[] = [
        {
            key: "all",
            label: t("reference_root_tracks_all"),
            onSelect: () =>
                updateVisibleReferenceRootTrackIds(
                    referenceRootTrackOptions.map((track) => track.id),
                ),
        },
        {
            key: "clear",
            label: t("reference_root_tracks_clear"),
            onSelect: () => updateVisibleReferenceRootTrackIds([]),
        },
        ...(referenceRootTrackOptions.length === 0
            ? [
                  {
                      key: "empty",
                      label: t("reference_root_tracks_empty"),
                      disabled: true,
                      separatorBefore: true,
                  },
              ]
            : referenceRootTrackOptions.map((track, index) => ({
                  key: track.id,
                  label: track.name,
                  // 颜色圆点进前导列：它说明"这一条在画布上是哪个颜色"，
                  // 与"前导图形"是同一件事，因此不需要一行手写的复合标签。
                  icon: (
                      <span
                          className="inline-block h-2.5 w-2.5 rounded-full"
                          style={{
                              background: buildReferencePitchStrokeColor(track.color, true),
                          }}
                      />
                  ),
                  checked: visibleReferenceRootTrackIds.includes(track.id),
                  // 分隔线只加在轨道列表**第一项**上（迁移前是一个独立 Separator）。
                  separatorBefore: index === 0,
                  /*
                   * 【复选不收起菜单】勾轨道是"开关"，不是"命令"：用户要连着勾几条、
                   * 并逐条看画布上的曲线变化。每勾一次就关掉菜单等于让他重开 N 次。
                   */
                  keepOpen: true,
                  onSelect: () => {
                      dispatch(toggleVisibleReferenceRootTrackId(track.id));
                      void dispatch(persistUiSettings());
                  },
                  onHover: () => setHoveredReferenceRootTrackId(track.id),
                  onHoverEnd: () => setHoveredReferenceRootTrackId(null),
              }))),
    ];

    return (
        <>
            {/* 参考轨道组 / 导入 MIDI：仅当切换到"音高"参数时显示（位置固定在"音高"左侧）。
                按钮走设计系统原语 AppButton（soft），简写 + ToolTip 保留全称。 */}
            {rootTrack && editParam === "pitch" ? (
                <React.Fragment>
                    <AppButton
                        // 【为什么锚点必须是这个按钮本身】菜单按锚点的视口矩形定位；
                        // 交给外层包装元素会让"右对齐"落在包装盒的右边而不是按钮的右边。
                        ref={anchorRef}
                        size="sm"
                        style={{ cursor: "pointer" }}
                        data-tooltip={t("reference_root_tracks")}
                        aria-haspopup="menu"
                        aria-expanded={open}
                        onClick={() => setOpen((value) => !value)}
                    >
                        {/* 第 9 级只保留下拉箭头：参考轨道组没有菜单 /
                                    快捷键入口，是**唯一入口**，不能整块隐藏，
                                    只能瘦身；全称仍在按钮的 ToolTip 里。 */}
                        <ToolbarSlot hideAt={9} tier={toolbarTier}>
                            {buildReferenceRootTrackTriggerElement(
                                `${tf("reference_root_tracks_short")}${
                                    visibleReferenceRootTrackIds.length > 0
                                        ? ` (${visibleReferenceRootTrackIds.length})`
                                        : ""
                                }`,
                            )}
                        </ToolbarSlot>
                        <ChevronDownIcon width="12" height="12" />
                    </AppButton>
                    <AppAnchoredMenu
                        open={open}
                        anchorRef={anchorRef}
                        menuRef={menuRef}
                        items={items}
                        onClose={() => setOpen(false)}
                        align="end"
                        ariaLabel={t("reference_root_tracks")}
                    />
                    {/* 第 8 级隐藏「导入 MIDI」：时间轴上同样能导入 MIDI
                                （`TimelinePanel` 也有入口），这里不是唯一路径。 */}
                    <ToolbarSlot hideAt={8} tier={toolbarTier}>
                        <span
                            className="inline-flex"
                            data-tooltip={pitchHardDisableReason ?? tf("midi_import")}
                        >
                            <AppButton
                                intent="primary"
                                emphasis="soft"
                                size="sm"
                                onClick={handleOpenMidiDialog}
                                disabled={!pitchEnabled}
                                style={{ cursor: "pointer" }}
                            >
                                {tf("midi_import")}
                            </AppButton>
                        </span>{" "}
                    </ToolbarSlot>
                </React.Fragment>
            ) : null}
        </>
    );
}
