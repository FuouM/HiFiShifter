/**
 * 主工具栏的**唯一**定义：桌面顶栏的一行，与移动端工具栏 sheet，共用这一份。
 *
 * 【为什么必须只有一份】移动端此前看不到工具栏 —— 外壳只渲染了菜单 sheet 与动作
 * 抽屉，而 `ACTION_META` 的 135 条动作里**没有一条**叫 autoScroll / ripple / snap /
 * dragDirection / playheadZoom。于是"自动滚屏"在手机上既没有按钮、也没有动作，
 * 用户报的"大部分工具栏功能用不了"就是这么来的。把渲染体抽到这里之后，
 * `ActionBar`（桌面）与 `MobileToolbarSheet`（移动）渲染的是**同一份控件定义**，
 * 新增一个按钮不可能只出现在桌面。
 *
 * 【为什么 `variant` 只决定排版】内容一旦按形态分叉，两边就会漂移（"桌面有、手机没有"
 * 正是这样长出来的）。形态差异全部落在 CSS（`index.css` 的 `html[data-form="mobile"]
 * .hs-toolbar`）：桌面是顶栏一行、按功能组换行；移动端是 sheet 里的可换行、
 * 可竖向滚动的面板，每个可点控件抬到 `--qt-hit-min`（触摸 44px）。
 */
import type { CSSProperties } from "react";
import { isPluginMode } from "../../../services/hostCapabilities";
import { Flex } from "@radix-ui/themes";
import { PitchSnapSettingsDialog } from "../PitchSnapSettingsDialog";
import { SnapGridSettingsDialog } from "../SnapGridSettingsDialog";
import { SplitTransitionSettingsDialog } from "../SplitTransitionSettingsDialog";
import { CustomScaleDialog } from "../CustomScaleDialog";
import { wholeDevicePxLength } from "../../../utils/devicePixelLine";
import { RecordingSettingsDialog } from "../RecordingSettingsDialog";
import { useToolbarStripModel } from "./useToolbarStripModel";
import { TempoGroup } from "./groups/TempoGroup";
import { TransportGroup } from "./groups/TransportGroup";
import { CaptureGroup } from "./groups/CaptureGroup";
import { UndoRedoGroup } from "./groups/UndoRedoGroup";
import { PanelTogglesGroup } from "./groups/PanelTogglesGroup";
import { EditTogglesGroup } from "./groups/EditTogglesGroup";
import { ViewTogglesGroup } from "./groups/ViewTogglesGroup";
import { SelectionTogglesGroup } from "./groups/SelectionTogglesGroup";
import { GroupingToggleGroup } from "./groups/GroupingToggleGroup";

export interface ToolbarStripProps {
    /** desktop = 桌面顶栏的一行；sheet = 移动端工具栏 sheet（可换行、可竖向滚动）。 */
    variant: "desktop" | "sheet";
}

export function ToolbarStrip({ variant }: ToolbarStripProps) {
    const model = useToolbarStripModel(variant);
    const {
        dpr,
        pitchSnapOpen,
        setPitchSnapOpen,
        snapSettingsOpen,
        setSnapSettingsOpen,
        splitTransitionOpen,
        setSplitTransitionOpen,
        customScaleOpen,
        setCustomScaleOpen,
        recordingSettingsOpen,
        setRecordingSettingsOpen,
        rootClass,
    } = model;

    return (
        <Flex
            role="toolbar"
            aria-label={model.t("a11y_toolbar")}
            align="center"
            gap="3"
            // 【为什么是 flex-wrap 而不是横向滚动】滚动条会吃掉横条的高度（26/32px 里
            // 再扣 10px），而 CSS 规定 `overflow-x: auto` 时 `overflow-y` 计算为 `auto`，
            // 于是容器成为裁剪上下文 —— 这正是 `AppToolbar` 把 `scrollable` 默认设成
            // false 的原因（见 ui/Toolbar.tsx）。主工具栏的功能都很重要，不能像参数
            // 编辑器那样分级隐藏，所以按**功能组**换行：`min-h-` 而不是 `h-`，让条形
            // 自然长高，下面的内容区自己让位。
            className={rootClass}
            data-toolbar-variant={variant}
            style={
                {
                    "--hs-toolbar-hairline": `${wholeDevicePxLength(1, dpr)}px`,
                } as CSSProperties
            }
        >
            {/* BPM & Time */}
            <TempoGroup model={model} />

            {/* Transport */}
            {/*
             * 【插件里为什么不再整组隐藏】此前 `transportControl` 为假时这组按钮**整个
             * 不渲染**，于是插件里连"宿主现在在不在播放"这个事实都没有任何显示，用户
             * 面对的是一个光秃秃的界面。按仓库既有纪律（`f8d339fc`）：显示但**说明**
             * 为什么点不动，而不是静默消失。
             *
             * 【为什么用 `aria-disabled` 而不是 `disabled`】原生 `disabled` 的元素不派发
             * 指针事件，`data-tooltip` 就永远弹不出来 —— 那正是"灰掉了但不说为什么"。
             * 用 `aria-disabled` 保留提示通道，点击处理里直接早退。
             *
             * 录音键在插件里没有对应命令（`recording.*` 全被 `pluginAllowsAction` 拒掉），
             * 仍然只在独立 App 里出现；插件形态下那个位置是 Capture 控件。
             */}
            <TransportGroup model={model} />

            {/* Capture：插件形态下"录制宿主音频"的入口。它长在传输栏上，因为用户对
                "录制"的心智模型就是一个传输栏上的键（见 `CaptureControl` 的文件头）。 */}
            {/* 捕获控制：只有插件形态有可录的宿主音频。独立 App 里连这一组都不渲染 ——
                空组会留下一条孤立的分隔线（`AppToolbarGroup` 的分隔线挂在组尾），
                桌面像素会因此改变。 */}
            {isPluginMode() ? <CaptureGroup /> : null}

            {/* ── 撤销 / 重做 ──────────────────────────────────────────
                独立成组、两侧以分隔线与其他按钮隔开；右键打开「操作记录」
                （非模态浮动窗口，打开期间照常编辑轨道，条目实时刷新）。 */}
            <UndoRedoGroup model={model} />

            {/* File Browser Toggle */}
            <PanelTogglesGroup model={model} />

            {/* Toolbar Toggles */}
            <>
                <EditTogglesGroup model={model} />
                <ViewTogglesGroup model={model} />
                <SelectionTogglesGroup model={model} />
                <GroupingToggleGroup model={model} />
            </>

            {/* Pitch Snap Settings Dialog */}
            {pitchSnapOpen && (
                <PitchSnapSettingsDialog open={pitchSnapOpen} onOpenChange={setPitchSnapOpen} />
            )}

            {splitTransitionOpen && (
                <SplitTransitionSettingsDialog
                    open={splitTransitionOpen}
                    onOpenChange={setSplitTransitionOpen}
                />
            )}

            {customScaleOpen && (
                <CustomScaleDialog open={customScaleOpen} onOpenChange={setCustomScaleOpen} />
            )}

            <RecordingSettingsDialog
                open={recordingSettingsOpen}
                onOpenChange={setRecordingSettingsOpen}
            />

            {snapSettingsOpen && (
                <SnapGridSettingsDialog
                    open={snapSettingsOpen}
                    onOpenChange={setSnapSettingsOpen}
                />
            )}

            {/* Snap Context Menu removed: right-click opens the settings dialog above. */}
        </Flex>
    );
}
