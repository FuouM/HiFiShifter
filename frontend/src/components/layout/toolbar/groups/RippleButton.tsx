/**
 * Ripple editing (auto follow-up) toolbar button: icon plus scope menu.
 */
import { useRef, useState } from "react";
import { Box } from "@radix-ui/themes";
import { useI18n } from "../../../../i18n/I18nProvider";
import { RIPPLE_SCOPES, type RippleScope } from "../../../../features/session/rippleMode";
import { AppAnchoredMenu } from "../../../../ui/Menu";
import { AppIconButton } from "../../../../ui";

// ── 波纹编辑（自动跟进）按钮 ──────────────────────────────────────

/**
 * 波纹编辑图标：一组“被向前推的剪辑块”+ 右侧箭头，表达后续剪辑自动跟进。
 *
 * `multiTrack` 为 true（全部轨道方向）时显示两行剪辑块，否则显示单行（按轨道方向）。
 * 按钮与菜单项共用它 —— 方向与图形的对应关系必须在两处是同一条，否则会出现
 * "按钮画两行、菜单写着按轨道"这种自相矛盾。
 *
 * `data-hs-ripple-icon` 让"当前画的是哪个方向"成为可断言的文本事实（组件测试直接读它，
 * 而不是比对整段 SVG 字符串）。
 */
function RippleIcon({ multiTrack }: { multiTrack: boolean }) {
    const rows = multiTrack ? [2.9, 6.9] : [4.9];
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 15 15"
            fill="none"
            xmlns="http://www.w3.org/2000/svg"
            aria-hidden="true"
            data-hs-ripple-icon={multiTrack ? "all" : "track"}
        >
            {rows.map((y) => (
                <g key={y}>
                    <rect
                        x="1.6"
                        y={y}
                        width="2.9"
                        height="2.4"
                        rx="0.6"
                        fill="currentColor"
                        opacity="0.45"
                    />
                    <rect
                        x="5.1"
                        y={y}
                        width="2.9"
                        height="2.4"
                        rx="0.6"
                        fill="currentColor"
                        opacity="0.75"
                    />
                    <rect x="8.6" y={y} width="2.9" height="2.4" rx="0.6" fill="currentColor" />
                </g>
            ))}
            <path
                d="M1.6 12.4H11.6"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinecap="round"
            />
            <path
                d="M8.9 10.5L11.6 12.4L8.9 14.3"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}

/**
 * 波纹编辑工具栏按钮：左键开关，右键在**按钮下方**展开方向菜单（按轨道 / 全部轨道）。
 *
 * 【为什么菜单只有两项】"关闭"不是一种方向 —— 它是开关的关闭态（左键）。旧版把它
 * 塞进同一个三值循环，于是"从全部轨道关掉"要先绕到"按轨道"，而菜单里还多出一个与
 * 开关重复的选项。
 */
export function RippleButton({
    enabled,
    scope,
    onToggle,
    onSelectScope,
}: {
    enabled: boolean;
    scope: RippleScope;
    onToggle: () => void;
    onSelectScope: (scope: RippleScope) => void;
}) {
    const { tf } = useI18n();
    const [menuOpen, setMenuOpen] = useState(false);
    const anchorRef = useRef<HTMLDivElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);

    return (
        // 锚点外壳：菜单贴在这个盒子下方展开（与参数编辑器的工具菜单同一种弹出面）。
        <Box ref={anchorRef} data-hs-context-menu>
            <AppIconButton
                data-toolbar-control="ripple"
                active={enabled}
                // 激活时用主题强调色（与相邻开关同款；不带 color 时 Radix 回落强调色）
                emphasis="accent"
                // 与"自动滚屏"同一格式：功能名：方向名。它同时是 aria-label，
                // 所以必须自带功能名 —— 只写方向名的话读屏用户听到的是一枚无名按钮。
                tooltip={tf(`ripple_tooltip_${scope}`)}
                tabIndex={-1}
                // 右下角小三角：提示"右键还有方向可选"（与自动滚屏 / 工具族按钮同一个记号）。
                menuCaret
                onClick={onToggle}
                onContextMenu={(e) => {
                    e.preventDefault();
                    setMenuOpen(true);
                }}
                icon={<RippleIcon multiTrack={scope === "all"} />}
            />
            <AppAnchoredMenu
                open={menuOpen}
                anchorRef={anchorRef}
                menuRef={menuRef}
                ariaLabel={tf("common_ripple")}
                onClose={() => setMenuOpen(false)}
                items={RIPPLE_SCOPES.map((value) => ({
                    key: `ripple-scope-${value}`,
                    label: tf(`ripple_mode_${value}`),
                    // 图标随项展示：单行 = 按轨道，双行 = 全部轨道，与按钮同源。
                    icon: <RippleIcon multiTrack={value === "all"} />,
                    checked: scope === value,
                    onSelect: () => onSelectScope(value),
                }))}
            />
        </Box>
    );
}
