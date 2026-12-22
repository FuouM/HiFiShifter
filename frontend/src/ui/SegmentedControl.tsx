/*
 * Segmented control primitive: pick one of a mutually exclusive group, accent-coloured active segment.
 * `role="radiogroup"` with roving tabindex; `fill` stretches it across a form row.
 * Design notes: docs/frontend/ui/SegmentedControl.md
 */
import { useRef, type KeyboardEvent, type ReactNode } from "react";

import { cx } from "./cx";

export interface AppSegmentedOption<T extends string> {
    value: T;
    label: ReactNode;
}

export interface AppSegmentedControlProps<T extends string> {
    /** 当前生效的选项值（受控）。 */
    value: T;
    options: ReadonlyArray<AppSegmentedOption<T>>;
    onChange: (value: T) => void;
    /** `sm`（表单字段内）/ `md`（页签行）。默认 `sm`。 */
    size?: "sm" | "md";
    /** 铺满容器宽度，各段均分（SoulWindow `.ds-segmented-switch--fill`）。 */
    fill?: boolean;
    /** 无障碍名称：radiogroup 需要可读名称。 */
    ariaLabel?: string;
    className?: string;
}

export function AppSegmentedControl<T extends string>({
    value,
    options,
    onChange,
    size = "sm",
    fill = false,
    ariaLabel,
    className,
}: AppSegmentedControlProps<T>) {
    const buttonRefs = useRef<Array<HTMLButtonElement | null>>([]);

    const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
        const index = options.findIndex((option) => option.value === value);
        let next = -1;
        if (event.key === "ArrowRight" || event.key === "ArrowDown") {
            next = (index + 1) % options.length;
        } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
            next = (index - 1 + options.length) % options.length;
        } else if (event.key === "Home") {
            next = 0;
        } else if (event.key === "End") {
            next = options.length - 1;
        }
        if (next < 0) return;
        event.preventDefault();
        const target = options[next];
        if (target.value !== value) onChange(target.value);
        buttonRefs.current[next]?.focus();
    };

    return (
        <div
            role="radiogroup"
            aria-label={ariaLabel}
            className={cx(
                "ds-segmented-switch",
                fill && "ds-segmented-switch--fill",
                size === "md" && "app-segmented--md",
                className,
            )}
            onKeyDown={onKeyDown}
        >
            {options.map((option, index) => {
                const active = option.value === value;
                return (
                    <button
                        key={option.value}
                        ref={(el) => {
                            buttonRefs.current[index] = el;
                        }}
                        type="button"
                        role="radio"
                        aria-checked={active}
                        tabIndex={active ? 0 : -1}
                        onClick={() => onChange(option.value)}
                        className={cx("win-button", "ds-segmented-btn", active && "active")}
                    >
                        <span className="ds-btn-text">{option.label}</span>
                    </button>
                );
            })}
        </div>
    );
}
