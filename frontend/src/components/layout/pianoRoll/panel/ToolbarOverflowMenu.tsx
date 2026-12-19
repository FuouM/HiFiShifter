/**
 * The "⋯" of the parameter toolbar: when width is insufficient, moves right-cluster controls into a menu rather than hiding them.
 * Menu copies render in full (`NEVER_HIDE_TIER`).
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/ToolbarOverflowMenu.md
 */
import { MixerHorizontalIcon } from "@radix-ui/react-icons";

import { ToolbarOverflowButton } from "../../shared/ToolbarOverflowButton";
import { ChildPitchGroup } from "./ChildPitchGroup";
import { ParamButtons } from "./ParamButtons";
import { ParamStaticControls } from "./ParamStaticControls";
import { ReferenceTrackGroup } from "./ReferenceTrackGroup";
import { NEVER_HIDE_TIER, TIER_ALL_PILLS, TIER_STATIC_PARAMS } from "../../shared/toolbarOverflow";
import type { ParamToolbarModel } from "./ParamToolbar";

export function ToolbarOverflowMenu({ m }: { m: ParamToolbarModel }) {
    const { tf, toolbarTier } = m;
    const pillsCollapsed = toolbarTier >= TIER_ALL_PILLS;
    /** 菜单里的副本：不参与让位（见模块头）。 */
    const menuModel: ParamToolbarModel = { ...m, toolbarTier: NEVER_HIDE_TIER };

    return (
        <ToolbarOverflowButton
            tier={toolbarTier}
            showAt={TIER_STATIC_PARAMS}
            label={tf("param_toolbar_more")}
            control="paramOverflow"
            icon={<MixerHorizontalIcon />}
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
        </ToolbarOverflowButton>
    );
}
