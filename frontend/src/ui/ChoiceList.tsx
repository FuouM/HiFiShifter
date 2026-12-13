/*
 * "Click to execute" option list primitive (`AppChoiceList`), as opposed to `AppSelect`'s select-then-confirm.
 * Reuses `useMenuKeyboard`; `role="menu"` + `menuitem`.
 * Design notes: docs/frontend/ui/ChoiceList.md
 */
import { useRef } from "react";
import type { ReactNode } from "react";

import { cx } from "./cx";
import { useMenuKeyboard } from "./useMenuKeyboard";

export interface AppChoiceOption {
    id: string;
    label: ReactNode;
    /**
     * 副行：说明或元信息（编解码器 / 声道 / 采样率 / 时长…）。
     * 渲染为 `.hs-type-label`（12px 弱化色），比标签低一档。
     */
    description?: ReactNode;
    disabled?: boolean;
}

export interface AppChoiceListProps {
    options: AppChoiceOption[];
    /** 点选即执行。 */
    onSelect: (id: string) => void;
    /** 列表的可访问名称。省略时由外层对话框的标题承担语境。 */
    ariaLabel?: string;
    className?: string;
}

export function AppChoiceList({ options, onSelect, ariaLabel, className }: AppChoiceListProps) {
    const listRef = useRef<HTMLDivElement | null>(null);
    useMenuKeyboard(listRef);

    /*
     * roving tabindex：整列只占**一个** Tab 停留点（第一个可用项），进入之后用
     * 方向键移动。与 `DockTabBar` / 菜单同一套约定 —— 若让每个选项都进 Tab 序，
     * 一个 8 项的列表就会把对话框的 Tab 路径拉长 8 倍。
     *
     * 不用 `useMemo`：列表项数是个位数，`findIndex` 的代价远小于一次依赖比较；
     * 而 memo 会引入"依赖写漏 → 停留点停在旧索引"的隐性错误（选项数组通常是
     * 渲染期新建的，依赖它等于每帧重算，memo 本来也没省下什么）。
     */
    const firstEnabledIndex = options.findIndex((option) => !option.disabled);

    return (
        <div
            ref={listRef}
            role="menu"
            aria-label={ariaLabel}
            className={cx("flex flex-col gap-2", className)}
        >
            {options.map((option, index) => (
                <button
                    key={option.id}
                    type="button"
                    role="menuitem"
                    disabled={option.disabled}
                    tabIndex={index === firstEnabledIndex ? 0 : -1}
                    onClick={() => {
                        if (option.disabled) return;
                        onSelect(option.id);
                    }}
                    className={cx(
                        "w-full rounded-qt-md border border-qt-border bg-qt-surface px-3 py-2 text-left",
                        "text-qt-md text-qt-text transition-colors",
                        option.disabled
                            ? "cursor-default opacity-50"
                            : "cursor-pointer hover:bg-qt-hover",
                    )}
                >
                    <span className="block">{option.label}</span>
                    {option.description ? (
                        <span className="hs-type-label mt-0.5 block text-qt-text-muted">
                            {option.description}
                        </span>
                    ) : null}
                </button>
            ))}
        </div>
    );
}
