/**
 * Parameter-editor toolbar split button "REAPER Take pitch" with a scope menu.
 * Left click exports the current track; right click opens the menu (scopes, counts, auto-write switch).
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/PitchBridgeMenu.md
 */
import { useCallback, useRef, useState } from "react";
import { Box } from "@radix-ui/themes";

import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import { toggleReaperAutoTakePitchWrite } from "../../../../features/session/slices/paramEditorPrefsSlice";
import {
    useHostPitchBridge,
    type PitchBridgeDirection,
} from "../../../../features/hostPitchBridge/useHostPitchBridge";
import { scopeClipIds, type PitchBridgeScope } from "../../../../features/hostPitchBridge/scope";
import { useI18n } from "../../../../i18n/I18nProvider";
import type { MessageKey } from "../../../../i18n/messages";
import type { AppMenuItemSpec } from "../../../../ui";
import { AppAnchoredMenu, AppIconButton } from "../../../../ui";
import type { PianoRollToolbarModel } from "./usePianoRollPanelModel";

type Props = {
    /** `s` / `dispatch` 只为底部那条"自动写入"开关服务（见模块头最后一段）。 */
    m: Pick<PianoRollToolbarModel, "dispatch" | "pitchBridgeScopes" | "s">;
};

/** 作用域的显示顺序：由窄到宽（与"我改动了多少东西"的直觉一致）。 */
const SCOPE_ORDER: readonly PitchBridgeScope[] = ["track", "selection", "all"];

/** 左键执行的那一项：方向与作用域都是**固定**的（见模块头最后两段）。 */
const PRIMARY_DIRECTION: PitchBridgeDirection = "export";
const PRIMARY_SCOPE: PitchBridgeScope = "track";

const SCOPE_LABEL_KEY: Record<PitchBridgeScope, MessageKey> = {
    track: "pitch_bridge_scope_track",
    selection: "pitch_bridge_scope_selection",
    all: "pitch_bridge_scope_all",
};

/**
 * 「互转」图标：两条反向的水平箭头。
 *
 * 【为什么画这个而不是用现成图标】Radix 的箭头类图标（DoubleArrowRight 等）读作
 * "快进 / 下一步"；这一项是**两个方向互为镜像**，只有反向双箭头能一眼读出来。
 * 尺寸 / 线宽与工具栏里手绘的几枚（音阶高亮、锁定）保持一致。
 */
function BridgeIcon() {
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 14 14"
            fill="none"
            xmlns="http://www.w3.org/2000/svg"
        >
            <path
                d="M2 5.1h8.1M8.3 3.3l2 1.8-2 1.8"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
            <path
                d="M12 8.9H3.9M5.7 7.1l-2 1.8 2 1.8"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}

export function PitchBridgeMenu({ m }: Props) {
    const { t, tVars } = useI18n();
    const { available, busy, run } = useHostPitchBridge();
    const { dispatch, s } = m;
    const [open, setOpen] = useState(false);
    const anchorRef = useRef<HTMLDivElement>(null);
    const menuRef = useRef<HTMLDivElement>(null);

    /** 按作用域取片段 id 并执行；空作用域不发命令（与置灰的菜单项同一条判据）。 */
    const runScope = useCallback(
        (direction: PitchBridgeDirection, scope: PitchBridgeScope) => {
            const ids = scopeClipIds(m.pitchBridgeScopes, scope);
            setOpen(false);
            if (ids.length === 0) return;
            void run(direction, ids);
        },
        [m.pitchBridgeScopes, run],
    );

    const scopesFor = useCallback(
        (direction: PitchBridgeDirection): AppMenuItemSpec[] =>
            SCOPE_ORDER.filter(
                // 没有选区时"选区内"恒为空：摆一个 (0) 只会让人以为选区丢了。
                (scope) => scope !== "selection" || m.pitchBridgeScopes.selection.length > 0,
            ).map((scope) => {
                const ids = scopeClipIds(m.pitchBridgeScopes, scope);
                return {
                    key: `${direction}-${scope}`,
                    label: tVars("pitch_bridge_scope_item", {
                        scope: t(SCOPE_LABEL_KEY[scope]),
                        count: ids.length,
                    }),
                    disabled: busy || ids.length === 0,
                    onSelect: () => runScope(direction, scope),
                };
            }),
        [busy, m.pitchBridgeScopes, runScope, t, tVars],
    );

    // 宿主不支持时整项不出现（不是置灰）：见模块头。
    if (!available) return null;

    const primaryIds = scopeClipIds(m.pitchBridgeScopes, PRIMARY_SCOPE);

    const items: AppMenuItemSpec[] = [
        {
            key: "import-heading",
            heading: true,
            label: t("pitch_bridge_import_heading"),
        },
        ...scopesFor("import"),
        {
            key: "export-heading",
            heading: true,
            label: t("pitch_bridge_export_heading"),
        },
        ...scopesFor("export"),
        /**
         * 自动写入：**开关**，不是又一次"现在转一遍"。
         *
         * 【为什么放在这里而不是"选项"菜单】它是这个功能的一部分，而用户想到它的时刻
         * 正是"我不想每次都点这一下"—— 也就是站在这个菜单前面的时候。
         *
         * 【为什么单独一行、分隔线之后】上面六项都会**立刻**改写东西；这一项只是改一个
         * 开关。混在同一组里，按一次右键就会看到七件"看起来一样"的事，其中一件点了不会
         * 发生任何可见变化。
         */
        {
            key: "auto-write",
            label: t("pitch_bridge_auto_write"),
            separatorBefore: true,
            checked: s.reaperAutoTakePitchWrite,
            onSelect: () => {
                dispatch(toggleReaperAutoTakePitchWrite());
                void dispatch(persistUiSettings());
            },
        },
    ];

    return (
        <Box ref={anchorRef} data-hs-context-menu>
            <AppIconButton
                // 与相邻开关同款：强调色由原语回落（这枚按钮不表达"开着"的状态，
                // 但同一排的图标按钮都用它，视觉上才是同族）。
                emphasis="accent"
                // 固定「功能名：动作名」—— 它同时是 aria-label，所以必须自带功能名。
                tooltip={t("pitch_bridge_tooltip_export_track")}
                tabIndex={-1}
                // 右下角小三角：提示"右键还有作用域可选"（与工具栏其它按钮同一个记号）。
                menuCaret
                disabled={busy || primaryIds.length === 0}
                onClick={() => runScope(PRIMARY_DIRECTION, PRIMARY_SCOPE)}
                onContextMenu={(event) => {
                    event.preventDefault();
                    setOpen(true);
                }}
                icon={<BridgeIcon />}
            />
            <AppAnchoredMenu
                open={open}
                anchorRef={anchorRef}
                menuRef={menuRef}
                ariaLabel={t("pitch_bridge_menu_tooltip")}
                onClose={() => setOpen(false)}
                items={items}
            />
        </Box>
    );
}
