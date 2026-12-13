/**
 * Parameter editor panel (assembly layer). `React.memo` here is part of the contract, not an optimization.
 * Design notes: docs/frontend/components/layout/PianoRollPanel.md
 */
import React from "react";
import { Flex } from "@radix-ui/themes";

import { usePianoRollPanelModel } from "./pianoRoll/panel/usePianoRollPanelModel";
import { PianoRollPlayheadBridge } from "./pianoRoll/panel/PianoRollPlayheadBridge";
import { ParamToolbar } from "./pianoRoll/panel/ParamToolbar";
import { EditorArea } from "./pianoRoll/panel/EditorArea";
import { PanelOverlays } from "./pianoRoll/panel/PanelOverlays";

/**
 * 参数编辑器面板的 props。
 *
 * 只有一个**跨渲染稳定**的字符串 —— 这正是下面能用 `React.memo` 的前提。
 */
interface PianoRollPanelProps {
    /**
     * 本窗体在停靠布局里的 id（由 `setPanelRenderer` 注入）。
     *
     * 用于判断"我是否与时间轴上下堆叠" —— 同步偏移只在堆叠时有意义。缺省时
     * 按面板 id 回退查找，保证单独渲染（测试、独立窗口）也能工作。
     */
    dockFormId?: string;
}

const PianoRollPanelImpl: React.FC<PianoRollPanelProps> = ({ dockFormId }) => {
    const m = usePianoRollPanelModel(dockFormId);
    const { view } = m;

    return (
        <Flex
            ref={view.paramEditorRef}
            direction="column"
            className="relative h-full w-full bg-qt-graph-bg border-t border-qt-border"
            // 编辑表面声明：文档级 pointerdown/focusin 捕获据此把整个参数
            // 编辑器（工具栏/标尺/卷帘）解析为「pianoRoll」表面，作为复制/
            // 剪切/粘贴等编辑快捷键的归属依据（见 focusSurface.ts）。
            data-hs-surface="pianoRoll"
            data-panel-hairline="pianoRoll"
        >
            <PianoRollPlayheadBridge
                visualPlayheadSecRef={view.visualPlayheadSecRef}
                hostRef={view.hostRef}
                scrollerRef={view.scrollerRef}
                pxPerSecRef={view.pxPerSecRef}
                contentWidth={view.contentWidth}
                invalidate={view.invalidate}
            />
            <ParamToolbar m={m.toolbar} />
            <EditorArea m={m.editor} />
            <PanelOverlays m={m.overlays} />
        </Flex>
    );
};

export const PianoRollPanel = React.memo(PianoRollPanelImpl);
