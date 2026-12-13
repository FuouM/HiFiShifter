/**
 * The "⋯" of the parameter toolbar: when width is insufficient, moves right-cluster controls into a menu rather than hiding them.
 * Menu copies render in full (`NEVER_HIDE_TIER`).
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/ToolbarOverflowMenu.md
 */
import { useRef, useState } from "react";
import { MixerHorizontalIcon } from "@radix-ui/react-icons";

import { AppAnchoredMenu, AppIconButton } from "../../../../ui";
import { ChildPitchGroup } from "./ChildPitchGroup";
import { ParamButtons } from "./ParamButtons";
import { ParamStaticControls } from "./ParamStaticControls";
import { ReferenceTrackGroup } from "./ReferenceTrackGroup";
import { ToolbarSlot } from "./toolbarParts";
import { NEVER_HIDE_TIER, TIER_ALL_PILLS, TIER_STATIC_PARAMS } from "../toolbarOverflow";
import type { ParamToolbarModel } from "./ParamToolbar";

export function ToolbarOverflowMenu({ m }: { m: ParamToolbarModel }) {
    const { tf, toolbarTier } = m;
    const pillsCollapsed = toolbarTier >= TIER_ALL_PILLS;
    /** 菜单里的副本：不参与让位（见模块头）。 */
    const menuModel: ParamToolbarModel = { ...m, toolbarTier: NEVER_HIDE_TIER };

    const anchorRef = useRef<HTMLButtonElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    const [open, setOpen] = useState(false);

    return (
        <>
            {/* 前 9 级只砍冗余、没有东西可收 —— 按钮从第 10 级起才出现。常挂载 +
                槽位控制显隐（而不是条件渲染），理由见模块头。 */}
            <ToolbarSlot showAt={TIER_STATIC_PARAMS} tier={toolbarTier}>
                {/* 【为什么是 ref 而不是 asChild】Radix 的 Trigger 需要 asChild 才能避免
                    `<button><button/></button>`（无效 HTML，且实测点击与键盘都打不开
                    菜单）。换成共享原语后不再有嵌套按钮的问题：触发器就是这一个按钮，
                    菜单按它的矩形定位。 */}
                <AppIconButton
                    ref={anchorRef}
                    tooltip={tf("param_toolbar_more")}
                    aria-label={tf("param_toolbar_more")}
                    tabIndex={-1}
                    icon={<MixerHorizontalIcon />}
                    aria-haspopup="menu"
                    aria-expanded={open}
                    onClick={() => setOpen((value) => !value)}
                />
            </ToolbarSlot>
            <AppAnchoredMenu
                open={open}
                anchorRef={anchorRef}
                menuRef={menuRef}
                onClose={() => setOpen(false)}
                // 触发器在工具栏最右侧：左对齐展开会横跨整个面板。
                align="end"
                ariaLabel={tf("param_toolbar_more")}
            >
                {/* 【为什么内边距写在这层 div 上而不是内容层】`.hs-menu__content` 的
                    `padding` 写在未分层的样式表里，优先级高于 Tailwind 工具类 ——
                    在内容层写 `p-1` 会被它压掉。 */}
                <div className="flex flex-col gap-2 p-1">
                    {pillsCollapsed ? (
                        <div className="flex flex-col items-start gap-2">
                            <ReferenceTrackGroup m={menuModel} />
                            <ChildPitchGroup m={menuModel} />
                            <div className="flex flex-wrap items-center gap-1">
                                <ParamButtons m={menuModel} />
                            </div>
                        </div>
                    ) : null}
                    <ParamStaticControls m={menuModel} />
                </div>
            </AppAnchoredMenu>
        </>
    );
}
